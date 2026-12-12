import { describe, expect, test } from 'bun:test'
import { ManualClock, settle } from './p2p_net'
import { FRAME_KEY_GRACE_MS, SWITCH_DELAY_MS } from '../e2ee/frame_keys'
import { openFrame, sealFrame } from '../sfu/e2ee'
import { newInstance, receiverKeys, type FrameKeys, type SenderKeys } from '../sfu/keys'
import { isP2pKeyId, P2pFrameKeys, P2P_KEY_ID_MAX } from '../sfu/p2p_keys'
import { e2eeSupported } from '../sfu/e2ee'
import { p2pSfu } from '../sfu/p2p'
import { transportFor } from '../sfu/switch'
import type { InstanceConnection } from '../instances'
import type { IceCache } from '../ice'
import type { Voice } from '../p2p/voice'

const audio = (n: number) => new Uint8Array([0xf8, n, n + 1, n + 2]).buffer

// Opens a frame once the receiving side derived its key (get answers null until then).
const opens = async (keys: FrameKeys, frame: ArrayBuffer) => {
  for (let i = 0; i < 20; i++) {
    const plain = await openFrame(frame.slice(0), keys)
    if (plain) return new Uint8Array(plain)
    await settle(3)
  }
  return null
}

const seal = (s: SenderKeys, n: number, counter: bigint) =>
  sealFrame(audio(n), s.current(), counter)

const party = async (clock: ManualClock) => {
  const keys = new P2pFrameKeys(clock)
  await keys.ready()
  return keys
}

// Everyone holds everyone else's current secret, as gvkey frames would carry them.
const exchange = (all: [string, P2pFrameKeys][]) => {
  for (const [who, keys] of all)
    for (const [other, theirs] of all)
      if (other !== who) {
        const { id, k } = keys.own()
        expect(theirs.add(who, id, k)).toBe(true)
      }
}

describe('P2P frame keys', () => {
  test("three participants open each other's frames, also per participant", async () => {
    const clock = new ManualClock()
    const all: [string, P2pFrameKeys][] = [
      ['ann', await party(clock)],
      ['ben', await party(clock)],
      ['cy', await party(clock)],
    ]
    exchange(all)
    for (const [who, keys] of all) {
      const sender = keys.forSender('audio')
      expect(isP2pKeyId(sender.current().id)).toBe(true)
      const frame = await seal(sender, 7, 0n)
      for (const [other, theirs] of all) {
        if (other === who) continue
        expect(await opens(theirs, frame)).toEqual(new Uint8Array(audio(7)))
        expect(
          await opens(
            theirs.of(() => who),
            await seal(sender, 8, 1n)
          )
        ).not.toBeNull()
        const third = all.find(([x]) => x !== who && x !== other)![0]
        expect(
          await opens(
            theirs.of(() => third),
            await seal(sender, 9, 2n)
          )
        ).toBeNull()
      }
    }
  })

  test("after a leave the others rotate and the leaver's copy opens nothing new", async () => {
    const clock = new ManualClock()
    const [ann, ben, cy] = [await party(clock), await party(clock), await party(clock)]
    exchange([
      ['ann', ann],
      ['ben', ben],
      ['cy', cy],
    ])
    const sender = ann.forSender('audio')
    expect(await opens(cy, await seal(sender, 1, 0n))).not.toBeNull()
    ben.drop('cy')
    await ann.rotate()
    const { id, k } = ann.own()
    ben.add('ann', id, k)
    expect(sender.current().id).not.toBe(id)
    let switched = 0
    sender.onRotate(() => (switched += 1))
    await clock.advance(SWITCH_DELAY_MS)
    expect(switched).toBe(1)
    expect(sender.current().id).toBe(id)
    const after = await seal(sender, 2, 1n)
    expect(await opens(ben, after)).not.toBeNull()
    expect(await opens(cy, after)).toBeNull()
  })

  test('new transforms take the new secret at once and never share a key', async () => {
    const clock = new ManualClock()
    const [ann, ben] = [await party(clock), await party(clock)]
    const one = ann.forSender('audio')
    await ann.ready()
    const two = ann.forSender('audio')
    expect(one.current().id).toBe(two.current().id)
    expect(one.current().instance).not.toEqual(two.current().instance)
    const [a, b] = [await seal(one, 1, 0n), await seal(two, 1, 0n)]
    expect(new Uint8Array(a).slice(-20)).not.toEqual(new Uint8Array(b).slice(-20))
    await ann.rotate()
    const three = ann.forSender('audio')
    expect(three.current().id).toBe(ann.own().id)
    ben.add('ann', ann.own().id, ann.own().k)
    expect(await opens(ben, await seal(three, 3, 0n))).not.toBeNull()
  })

  test('a join can guard its audio, camera and screen at once', async () => {
    const keys = await party(new ManualClock())
    const senders = (['audio', 'camera', 'screen'] as const).map(s => keys.forSender(s))
    expect(new Set(senders.map(s => s.current().key)).size).toBe(3)
  })

  test('a transform that starts while a rotation runs moves to the new secret too', async () => {
    const clock = new ManualClock()
    const ann = await party(clock)
    const rotating = ann.rotate()
    const late = ann.forSender('audio')
    const first = late.current().id
    await rotating
    await clock.advance(SWITCH_DELAY_MS)
    expect(late.current().id).not.toBe(first)
    expect(late.current().id).toBe(ann.own().id)
  })

  test('taking too many senders never evicts a live transform from future rotations', async () => {
    const clock = new ManualClock()
    const keys = new P2pFrameKeys(clock, 3)
    const [early, released, last] = await keys.take(3)
    const prior = early.current().id
    expect(
      await keys.take(1).then(
        () => true,
        () => false
      )
    ).toBe(false)
    released.release?.()
    const [next] = await keys.take(1)
    const rotated = await keys.rotate()
    await clock.advance(SWITCH_DELAY_MS)
    expect(released.current().id).toBe(prior)
    expect([early, last, next].map(s => s.current().id)).toEqual(Array(3).fill(rotated.id))
    keys.dispose()
  })

  test('reconnecting repeatedly keeps the original sender keyed', async () => {
    const clock = new ManualClock()
    const keys = await party(clock)
    const original = keys.forSender('audio')
    for (let i = 0; i < 12; i++) {
      const link = await keys.take(3)
      for (const sender of link) sender.release?.()
    }
    const rotated = await keys.rotate()
    await clock.advance(SWITCH_DELAY_MS)
    expect(original.current().id).toBe(rotated.id)
    keys.dispose()
  })

  test('receiver notifications follow one publisher and stop when its transport closes', () => {
    const keys = new P2pFrameKeys(new ManualClock())
    const guards = new Set<() => void>()
    const receiver = receiverKeys(
      keys.of(() => 'jo'),
      guards
    )
    let updates = 0
    const off = receiver.onRotate(() => {
      updates++
    })
    keys.add('lee', 1, new Uint8Array(32))
    expect(updates).toBe(0)
    keys.add('jo', 2, new Uint8Array(32))
    expect(updates).toBe(1)
    keys.changed()
    expect(updates).toBe(2)
    for (const release of guards) release()
    expect(guards.size).toBe(0)
    off()
    keys.drop('jo')
    expect(updates).toBe(2)
    keys.dispose()
  })

  test('a quiet receiver gets an expiry notification even without another rotation', async () => {
    const clock = new ManualClock()
    const receiver = await party(clock)
    const sender = await party(clock)
    const { id, instance } = sender.forSender('audio').current()
    const from = receiver.of(() => 'ann')
    receiver.add('ann', id, sender.own().k)
    expect(from.get(id, instance)).toBeNull()
    await settle(3)
    expect(from.get(id, instance)).not.toBeNull()
    const cached: boolean[] = []
    from.onRotate(() => cached.push(from.get(id, instance) !== null))
    const next = await sender.rotate()
    receiver.add('ann', next.id, next.k)
    await clock.advance(FRAME_KEY_GRACE_MS - 1)
    expect(cached).toEqual([true])
    await clock.advance(1)
    expect(cached).toEqual([true, false])
    receiver.dispose()
    sender.dispose()
  })

  test('other publishers cannot evict a working key or reset its replay window', async () => {
    const clock = new ManualClock()
    const receiver = await party(clock)
    const sender = await party(clock)
    const source = sender.forSender('audio')
    const { id, instance } = source.current()
    receiver.add('ann', id, sender.own().k)
    const from = receiver.of(() => 'ann')
    const frame = await seal(source, 5, 0n)
    expect(await opens(from, frame)).not.toBeNull()
    const key = from.get(id, instance)
    for (let i = 0; i < 5; i++) {
      const who = 'other' + i
      receiver.add(who, i, new Uint8Array(32).fill(i))
      const other = receiver.of(() => who)
      for (let j = 0; j < 70; j++) other.get(i, newInstance())
    }
    await settle(5)
    expect(from.get(id, instance)).toBe(key)
    expect(await openFrame(frame, from)).toBeNull()
    expect(await opens(from, await seal(source, 6, 1n))).not.toBeNull()
    receiver.dispose()
    sender.dispose()
  })

  test('an earlier secret opens for the grace period after a newer one arrives', async () => {
    const clock = new ManualClock()
    const [ann, ben] = [await party(clock), await party(clock)]
    const sender = ann.forSender('audio')
    const first = sender.current()
    ben.add('ann', ann.own().id, ann.own().k)
    await ann.rotate()
    ben.add('ann', ann.own().id, ann.own().k)
    expect(await opens(ben, await sealFrame(audio(1), first, 0n))).not.toBeNull()
    await clock.advance(FRAME_KEY_GRACE_MS + 1)
    expect(await opens(ben, await seal(sender, 2, 1n))).not.toBeNull()
    expect(await opens(ben, await sealFrame(audio(3), first, 2n))).toBeNull()
  })

  test('bad secrets are refused, a transform needs ready keys, and dispose ends it all', async () => {
    const clock = new ManualClock()
    const keys = new P2pFrameKeys(clock)
    expect(() => keys.forSender('audio')).toThrow()
    expect(keys.add('ann', -1, new Uint8Array(32))).toBe(false)
    expect(keys.add('ann', P2P_KEY_ID_MAX, new Uint8Array(32))).toBe(false)
    expect(keys.add('ann', 1.5, new Uint8Array(32))).toBe(false)
    expect(keys.add('ann', 5, new Uint8Array(16))).toBe(false)
    expect(keys.add('ann', 5, new Uint8Array(32))).toBe(true)
    let told = 0
    keys.onRotate(() => (told += 1))
    keys.dispose()
    expect(told).toBe(1)
    expect(keys.add('ann', 6, new Uint8Array(32))).toBe(false)
    expect(() => keys.forSender('audio')).toThrow()
  })
})

describe('P2P calls on the media server', () => {
  test('a device that cannot seal frames keeps the call on the mesh and never dials', async () => {
    expect(e2eeSupported()).toBe(false)
    const keys = await party(new ManualClock())
    let sockets = 0
    const voice = {
      current: () => ({ room: 'r', ch: 'c' }),
      sfuKeys: () => keys,
      sfuPeer: () => true,
      sfuRid: () => 'rid',
      sfuUser: () => null,
      sfuJoined: () => {},
    } as unknown as Voice
    const conn = {
      info: { sfu: true },
      sfuSocket: () => {
        sockets += 1
        throw new Error('no socket here')
      },
    } as unknown as InstanceConnection
    const plan = p2pSfu({
      conn,
      ice: {} as IceCache,
      sfuOn: () => true,
      at: () => 2,
      voice: () => voice,
    })
    const t = { p2pRoom: 'r', ch: 'c' }
    expect(plan.offered(t)).toBe(true)
    expect(plan.offered({ p2pRoom: 'r', ch: 'other' })).toBe(false)
    expect(plan.e2ee(t)).toBe('required')
    expect(plan.session?.(t)).toBe('rid')
    const want = transportFor({
      count: 6,
      at: plan.at(),
      sfu: plan.offered(t),
      peersOk: [true, true, true, true, true],
      e2ee: plan.e2ee(t),
      e2eeOk: e2eeSupported(),
    })
    expect(want).toBe('mesh')
    const link = plan.open(t, { track: () => {}, gone: () => {}, ended: () => {} })
    const mic = { kind: 'audio', stop: () => {} } as unknown as MediaStreamTrack
    let refused = false
    await link.join(mic).catch(() => (refused = true))
    expect(refused).toBe(true)
    expect(sockets).toBe(0)
    // The link hands video to its client, which owns a track it can't send and stops it.
    let stopped = false
    const camera = { kind: 'video', stop: () => (stopped = true) } as unknown as MediaStreamTrack
    await link.send('camera', camera)
    expect(stopped).toBe(true)
  })
})
