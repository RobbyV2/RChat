import 'fake-indexeddb/auto'
import { BinaryWriter, WireType } from '@bufbuild/protobuf/wire'
import { expect, test } from 'bun:test'
import { openStore, wipe } from '../e2ee/storage'
import { bindScope } from '../mesh_peer/access'
import { clearKeys, exchange } from '../mesh_peer/exchange'
import { remember, reserve } from '../mesh_peer/ledger'
import { openText } from '../mesh_peer/rules'
import { SerialInput } from '../mesh_serial/frames'
import { approvedPacket, incomingPacket, type PeerTransmission } from '../mesh_serial/peer'
import type { Observation } from '../mesh_serial/config'
import { emptySummary } from '../p2p/acl/summary'
import type { AclContent } from '../p2p/acl/rules'
import { RULES_HISTORY } from '../p2p/acl/constants.gen'
import { P } from '../p2p/state'
import { parseP2pMemberList } from '../member_list'
import { own } from './helpers/fixture'
import { pipePair, waitFor } from './p2p_net'
import { connect, device, epoch, meshWasm, scope } from './mesh_peer_fixture'

test('concurrent reservations share airtime and spend counters durably before use', async () => {
  const scope = own('mesh-peer-counter-test', wipe)
  const first = own(await openStore(scope), db => db.close())
  const second = own(await openStore(scope), db => db.close())
  const request = {
    key: 'key',
    node: 'node',
    device: 'device',
    space: 'scope',
    rate: 30,
    slow: 0,
    now: epoch,
  }
  const results = await Promise.allSettled([reserve(first, request), reserve(second, request)])
  const successes = results.filter(r => r.status === 'fulfilled')
  expect(successes).toHaveLength(1)
  const { counter } = successes[0].value
  expect(counter).toBeLessThan(2 ** 31)
  await expect(reserve(first, { ...request, key: 'different', device: 'other' })).rejects.toThrow(
    '30 s'
  )
  await expect(reserve(first, { ...request, slow: 90, now: epoch + 30 })).rejects.toThrow('60 s')
  first.close()
  const reopened = own(await openStore(scope), db => db.close())
  expect(await reserve(reopened, { ...request, now: epoch + 30 })).toEqual({
    previous: epoch,
    counter: counter + 1,
  })
  await reopened.put('meta', 2 ** 32, 'mesh-next:key')
  await expect(reserve(reopened, { ...request, now: epoch + 60 })).rejects.toThrow('new mesh keys')
  await reopened.put('meta', 'broken', 'mesh-next:key')
  await expect(reserve(reopened, { ...request, now: epoch + 60 })).rejects.toThrow('storage')
})

test('receipt identity is the frame hash, with two candidates allowed per key and counter', async () => {
  const scope = own('mesh-peer-receipt-test', wipe)
  const db = own(await openStore(scope), db => db.close())
  const item = { key: 'one', counter: 8, minute: 5, hash: 'first' }
  expect(await remember(db, item, 0)).toBe(true)
  expect(await remember(db, item, 0)).toBe(false)
  expect(await remember(db, { ...item, hash: 'second' }, 0)).toBe(true)
  expect(await remember(db, { ...item, hash: 'third' }, 0)).toBe(false)
  expect(await remember(db, { ...item, key: 'other', hash: 'third' }, 0)).toBe(true)
})

test('pausing a serial read preserves the next bytes and an unissued request cannot transmit', async () => {
  const stop = new AbortController()
  let send!: (bytes: Uint8Array) => void
  const input = new SerialInput(
    new ReadableStream<Uint8Array>({
      start(controller) {
        send = bytes => controller.enqueue(bytes)
      },
    }).getReader()
  )
  const first = input.next(stop.signal)
  stop.abort()
  await expect(first).rejects.toThrow()
  send(Uint8Array.of(0x94, 0xc3, 0, 2, 0x38, 7))
  const { signal } = new AbortController()
  expect([...(await input.next(signal))]).toEqual([0x38, 7])
  await expect(approvedPacket({} as PeerTransmission, {} as Observation, signal)).rejects.toThrow(
    'pending'
  )
})

test('two admitted hybrid sessions exchange signed keys and verify encrypted peer text locally', async () => {
  const wasm = await meshWasm()
  const a = device()
  const b = device()
  const wires = pipePair(a.peer, b.peer)
  const right = connect(b, wires.b, 'responder')
  const left = connect(a, wires.a, 'initiator')
  await waitFor(() => left.state === 'ready' && right.state === 'ready', 'hybrid sessions', 2000)
  const l = scope(a, left)
  const r = scope(b, right)
  const signal = AbortSignal.timeout(3000)
  const [mine, theirs] = await Promise.all([
    exchange(l.bound, wasm, signal),
    exchange(r.bound, wasm, signal),
  ])
  own(mine, clearKeys)
  own(theirs, clearKeys)
  expect(mine[0].own.topic()).toBe(theirs[0].peer.topic())
  expect(mine[0].own.id()).toEqual(theirs[0].peer.id())
  expect(mine[0].own.id()).not.toEqual(theirs[0].own.id())
  expect(mine[1].own.topic()).not.toBe(mine[0].own.topic())
  left.close('closed')
  expect(l.bound.current()?.send).toBe(true)
  const key = mine[0].own
  expect(key.seal_reserved('hello', 2, 0, epoch, 30, true, true)).toBeUndefined()
  expect(key.seal_reserved('hello', 2, 0, epoch, 30, false, false)).toBeUndefined()
  const frame = key.seal_reserved('hello', 2, 0, epoch, 30, true, false)!
  expect(openText(theirs[0].peer, frame, epoch)?.text).toBe('hello')
  expect(openText(theirs[0].own, frame, epoch)).toBeNull()
  const packet = (port: number, mqtt = false) =>
    new BinaryWriter()
      .tag(2, WireType.LengthDelimited)
      .fork()
      .tag(1, WireType.Bit32)
      .fixed32(123)
      .tag(2, WireType.Bit32)
      .fixed32(0xffffffff)
      .tag(3, WireType.Varint)
      .uint32(1)
      .tag(4, WireType.LengthDelimited)
      .fork()
      .tag(1, WireType.Varint)
      .uint32(port)
      .tag(2, WireType.LengthDelimited)
      .bytes(frame)
      .join()
      .tag(14, WireType.Varint)
      .bool(mqtt)
      .join()
      .finish()
  const reading = { index: 1, node: { number: 456 } } as Observation
  expect(incomingPacket(packet(300), reading)).toEqual(frame)
  expect(incomingPacket(packet(301), reading)).toBeNull()
  expect(incomingPacket(packet(300, true), reading)).toBeNull()
  expect(() => incomingPacket(Uint8Array.of(0x40, 1), reading)).toThrow('changed')
  frame[frame.length - 1] ^= 1
  expect(openText(theirs[0].peer, frame, epoch)).toBeNull()
  l.mark.abort()
  expect(l.bound.current()).toBeNull()
})

test('room selection binds both admitted devices to the evaluated channel and ACL position', async () => {
  const a = device()
  const b = device()
  const pipes = pipePair(a.peer, b.peer)
  const right = connect(b, pipes.b, 'responder')
  const left = connect(a, pipes.a, 'initiator')
  await waitFor(() => left.state === 'ready' && right.state === 'ready', 'room devices', 2000)
  const { bound } = scope(a, left)
  const { app, node, remote } = bound
  const chat = { room: 'room-1', ch: 'general', peer: '' }
  const sum = emptySummary()
  sum.heads = ['current']
  sum.rules = RULES_HISTORY
  sum.owners = [node.ik, remote.ik]
  sum.channels.general = { kind: 'text', name: 'general', pos: 1 } as unknown as AclContent
  for (const { ik, dk } of [node, remote]) {
    sum.members[ik] = {
      m: 'join',
      rank: [1, ik],
      perms: P.ViewChannel | P.SendMessages,
      roles: [],
      devs: [dk],
      profile: null,
    }
  }
  const view = {
    rules: sum.rules,
    owners: sum.owners,
    members: [],
    me: 'join',
    bridgesIn: [],
    memberList: parseP2pMemberList(null),
    channels: [{ id: chat.ch, kind: 'text', send: true }],
  }
  Object.assign(app.useP2p.getState(), { server: chat, chat, servers: { [chat.room]: view } })
  Object.assign(app, { servers: { sumOf: () => sum, readOnly: () => null } })
  const room = bindScope(app, chat, left)
  expect(room.check().receive).toBe(true)
  expect(bound.current()).toBeNull()
  sum.heads = ['next']
  expect(room.current()).toBeNull()
  sum.members[remote.ik].devs = []
  expect(() => bindScope(app, chat, left)).toThrow('authorized')
  sum.members[remote.ik].devs = [remote.dk]
  sum.members[remote.ik].m = 'ban'
  expect(() => bindScope(app, chat, left)).toThrow('authorized')
})
