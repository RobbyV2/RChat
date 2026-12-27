import { expect, test } from 'bun:test'
import type { AccountSession } from '../client/session'
import { ManualTime, flush } from '../clock'
import { toBase64 } from '../bytes'
import { openText } from '../mesh_peer/rules'
import { meshWasm, epoch } from './mesh_peer_fixture'
import type { Schema } from '../schema'
import { openWakuMesh, wakuMeshAvailable } from '../waku'
import { wakuChoices, chooseWakuNode } from '../waku/provider'

const choice = { name: 'studio', cluster: 66, shard: 3, selection: 'cd'.repeat(16) }
const topic = '/rchat/1/m-01234567-3/proto'
const bytes = (id: number) => {
  const frame = new Uint8Array(49)
  frame[0] = 0x61
  frame[48] = id
  return frame
}

interface Command {
  node: typeof choice
  handle: string
  action: string
  consent: boolean
  topics: string[]
  frame: { topic: string; payload: string } | null
}

// Stop at RChat's authenticated API boundary. Decode simulated replies with
// the actual operation schema. The Rust fixture covers the node's REST calls.
function client() {
  const time = new ManualTime(1_767_225_600_000 + 3 * 86_400_000)
  const session = new AbortController()
  const calls: Command[] = []
  const rows: unknown[] = []
  const nodes = [choice]
  const account = {
    id: 'ann@local',
    mode: 'shown',
    time,
    lifetime: { sessionMark: () => session.signal },
    store: {
      getState: () => ({
        instance: { id: 'local' },
        token: {},
        me: { username: 'ann' },
        guest: false,
        e2ee: { device: null },
        settings: { p2p: true },
      }),
      subscribe: () => () => {},
    },
    api: {
      async call(op: { ok: Schema<unknown> }, args: { body?: Command; signal: AbortSignal }) {
        args.signal.throwIfAborted()
        const cmd = args.body
        if (cmd) calls.push(cmd)
        const response = op.ok.parse(
          cmd ? { frames: cmd.action === 'poll' ? rows.splice(0) : [] } : { nodes }
        )
        if (!response.ok) throw new Error('Malformed response')
        return response.value
      },
    },
  } as unknown as AccountSession
  const received: Uint8Array[] = []
  const scope = {
    relay: true as const,
    account,
    signal: new AbortController().signal,
    topics: [topic],
    accepts: (frame: Uint8Array) => (frame[48] ? topic : undefined),
    receive: (frame: Uint8Array) => {
      received.push(frame)
    },
  }
  return { account, scope, session, time, calls, rows, nodes, received }
}

test('selection does no relay I/O and the switch binds subscribe, poll, push and close to the exact choice', async () => {
  const f = client()
  const [selected] = await wakuChoices(f.account, f.scope.signal)
  let ended = 0
  const stop = chooseWakuNode(f.account, selected, () => {
    ended++
  })!
  expect(f.calls).toHaveLength(0)
  const mesh = (await openWakuMesh(f.scope))!
  expect(f.calls).toHaveLength(1)
  const handle = f.calls[0].handle
  expect(handle).toMatch(/^[0-9a-f]{32}$/)
  expect(f.calls[0]).toEqual({
    node: choice,
    action: 'subscribe',
    handle,
    consent: true,
    topics: [topic],
    frame: null,
  })
  f.rows.push(
    { topic, payload: toBase64(bytes(0)) },
    { topic, payload: toBase64(bytes(1)) },
    { topic: '/other', payload: toBase64(bytes(2)) }
  )
  f.time.advance(1000)
  await flush()
  expect(f.received).toEqual([bytes(1)])
  expect(await mesh.publish(bytes(3))).toBe(true)
  expect(f.calls[2].frame).toEqual({ topic, payload: toBase64(bytes(3)) })
  mesh.close()
  f.time.advance(60_000)
  await flush()
  expect(f.calls.map(c => c.action)).toEqual(['subscribe', 'poll', 'push', 'close'])
  expect(f.calls[3].consent).toBe(false)
  expect(f.calls.every(c => c.node.name === 'studio' && c.handle === handle)).toBe(true)
  stop()
  expect(ended).toBe(1)
  expect(f.time.pending).toBe(0)
})

test('a malformed node list, invalid poll or ended login cannot keep a private filter open', async () => {
  const f = client()
  f.nodes[0] = { ...choice, cluster: 1 }
  await expect(wakuChoices(f.account, f.scope.signal)).rejects.toThrow('Malformed response')
  expect(chooseWakuNode(f.account, f.nodes[0], () => {})).toBeNull()
  expect(f.calls).toHaveLength(0)
  chooseWakuNode(f.account, choice, () => {})
  const mesh = (await openWakuMesh(f.scope))!
  f.rows.push({ topic, payload: 'a'.repeat(293) })
  f.time.advance(1000)
  await flush()
  expect(wakuMeshAvailable(f.account)).toBe(false)
  expect(await mesh.publish(bytes(2))).toBe(false)
  expect(f.calls.map(c => c.action)).toEqual(['subscribe', 'poll', 'close'])
  chooseWakuNode(f.account, choice, () => {})
  await openWakuMesh(f.scope)
  f.session.abort()
  f.time.advance(10000)
  await flush()
  // The old login's idle filter expires server-side. A different session
  // is never used to clean up the previous owner's node.
  expect(f.calls.map(c => c.action)).toEqual(['subscribe', 'poll', 'close', 'subscribe'])
  expect(f.time.pending).toBe(0)
})

test('the real mesh reader rejects a forged tag and a different sender on the same route', async () => {
  const f = client()
  const wasm = await meshWasm()
  const at = epoch + 3 * 86400
  const salt = new Uint8Array(32).fill(7)
  const key = (id: number) =>
    wasm.mesh_peer_key(salt, new Uint8Array(32).fill(id), 'p:local:room', 3)!
  const peer = key(8)
  const other = key(9)
  const close = chooseWakuNode(f.account, choice, () => {})!
  try {
    const route = peer.topic()
    expect(other.topic()).toBe(route)
    const mesh = (await openWakuMesh({
      ...f.scope,
      topics: [route],
      accepts: frame => (openText(peer, frame, at) ? route : undefined),
    }))!
    const first = peer.seal_reserved('radio text', 1, 0, at, 30, true, false)!
    const second = peer.seal_reserved('remote text', 2, at, at + 30, 30, true, false)!
    const unrelated = other.seal_reserved('different sender', 1, 0, at, 30, true, false)!
    const forged = first.slice()
    forged[forged.length - 1] ^= 1
    expect(await mesh.publish(forged)).toBe(false)
    expect(await mesh.publish(unrelated)).toBe(false)
    expect(await mesh.publish(first)).toBe(true)
    expect(f.calls[1].frame).toEqual({ topic: route, payload: toBase64(first) })
    expect(JSON.stringify(f.calls)).not.toContain('radio text')
    for (const frame of [forged, unrelated, first, second])
      f.rows.push({ topic: route, payload: toBase64(frame) })
    f.time.advance(1000)
    await flush()
    expect(f.received).toEqual([second])
    expect(openText(peer, f.received[0], at + 30)?.text).toBe('remote text')
  } finally {
    close()
    peer.free()
    other.free()
  }
})
