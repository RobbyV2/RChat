import { afterEach, describe, expect, test } from 'bun:test'
import {
  recsDigest,
  signCheckpoint,
  type CheckpointBody,
  type Transfer,
} from '../p2p/acl/checkpoint'
import { claimedId2, type WireV2 } from '../p2p/event_v2'
import type { Message } from '../p2p/frames'
import { RULES_VERSION } from '../p2p/acl/rules'
import type { Session } from '../p2p/session'
import type { ServerCtx } from '../p2p/server/context'
import * as checkpoints from '../p2p/server/checkpoints'
import type { CpServing, Sync } from '../p2p/sync'
import {
  general,
  Hub,
  joinWithCode,
  limits,
  makeMember,
  ManualClock,
  pump,
  stopAll,
  type Member,
} from './p2p_server_net'

// Joining through a checkpoint: a joiner that holds none of a server's history takes an owner's
// checkpoint from a peer, shows the server at once marked verifying, and verifies it in the
// background; a lying one is discarded and its signer reported; an older peer is never asked.

afterEach(stopAll)

const cx = (m: Member) => m.servers as unknown as ServerCtx
const syncOf = (m: Member) => (m.servers as unknown as { sync: Sync }).sync
const hostOf = (m: Member) => (m.servers as unknown as ServerCtx).host
// The checkpoints a member's sync serves (the object it was made with).
const servingOf = (m: Member) =>
  (syncOf(m) as unknown as { deps: { checkpoints: CpServing } }).deps.checkpoints

// Members whose owners serve checkpoints of small servers at once.
const member = async (hub: Hub, name: string, clock: ManualClock) => {
  const m = await makeMember(hub, name, clock)
  const l = limits(m)
  l.server.checkpointMin = 5
  l.server.checkpointMs = 0
  l.server.verifyStep = 10
  return m
}

// A server with `n` renames (ACL events; a lone owner makes at most 24 before others acknowledge
// them), and its owner's checkpoint of it.
const server = async (clock: ManualClock, a: Member, n: number) => {
  const room = await a.servers.create('Big')
  for (let i = 0; i < n; i++) await a.servers.emitter.setName(room, `Big ${i}`)
  checkpoints.offer(cx(a), room)
  await pump(clock, () => checkpoints.serving(cx(a)).has(room), 'checkpoint built')
  return room
}

const refusal = async (fn: () => Promise<unknown>) => {
  try {
    await fn()
    return null
  } catch (e) {
    return (e as Error).message
  }
}

// Verification steps wait until released.
const gate = (m: Member) => {
  const host = hostOf(m)
  const real = host.verifyStep.bind(host)
  let open = false
  host.verifyStep = async (room, now, budget) =>
    open ? real(room, now, budget) : { done: null, delta: null, state: 'verifying' as const }
  return () => {
    open = true
  }
}

describe('joining through a checkpoint', () => {
  test('the joiner shows the server while verifying, posts and joins, and other ACL actions wait', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await member(hub, 'Alice', clock)
    const b = await member(hub, 'Bob', clock)
    const room = await server(clock, a, 15)
    const release = gate(b)
    await joinWithCode(clock, a, room, b)
    expect(checkpoints.verifyState(cx(b), room)).toBe('verifying')
    expect(b.servers.views.view(room)?.name).toBe('Big 14')
    expect(
      b.servers
        .views.view(room)
        ?.members.map(m => m.ik)
        .sort()
    ).toEqual([a.node.ik, b.node.ik].sort())
    await b.servers.messages.send(room, { ch: general(b, room), body: 'hello while verifying' })
    expect(await refusal(() => b.servers.emitter.setName(room, 'Mine'))).toBe(
      'Available when verification finishes.'
    )
    release()
    await pump(clock, () => checkpoints.verifyState(cx(b), room) === 'verified', 'verified', 60_000)
    expect(b.servers.views.view(room)?.name).toBe('Big 14')
    await b.servers.messages.send(room, { ch: general(b, room), body: 'after' })
    await pump(
      clock,
      async () =>
        (await a.servers.loadChannel(room, general(a, room))).messages.some(
          m => m.body === 'hello while verifying'
        ),
      'a got the message'
    )
  }, 120_000)

  test('a verification that fails on the way loads the server again from storage', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await member(hub, 'Alice', clock)
    const b = await member(hub, 'Bob', clock)
    const room = await server(clock, a, 10)
    const host = hostOf(b)
    host.verifyStep = () => Promise.reject(new Error('the evaluator went away'))
    await joinWithCode(clock, a, room, b)
    await pump(clock, () => checkpoints.verifyState(cx(b), room) === null, 'recovered')
    expect(b.servers.views.view(room)?.name).toBe('Big 9')
    expect(b.servers.views.view(room)?.checkpoint).toBeNull()
    await b.servers.messages.send(room, { ch: general(b, room), body: 'after recovery' })
    await pump(
      clock,
      async () =>
        (await a.servers.loadChannel(room, general(a, room))).messages.some(
          m => m.body === 'after recovery'
        ),
      'a got it'
    )
  }, 120_000)

  test("a lying owner's checkpoint is discarded and reported to who handles reports", async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await member(hub, 'Alice', clock)
    const b = await member(hub, 'Bob', clock)
    const room = await server(clock, a, 12)
    // Alice's device records one rename at another depth than it had, and signs that.
    const served = servingOf(a)
    const n = served.chunk(room, 0)!.n
    const t = JSON.parse(
      Array.from({ length: n }, (_, i) => served.chunk(room, i)!.data).join('')
    ) as Transfer
    const k = t.recs.findIndex(r => r.cls !== 'D' && r.depth < 0)
    t.recs[k] = { ...t.recs[k], depth: t.recs[k].depth - 1 }
    const author = a.node.author()!
    const { sig: _s, isig: _i, ikh: _k, ...rest } = t.cp
    const sigs = new Map(t.events.map(e => [claimedId2(e), (e as WireV2).sig]))
    const c2: CheckpointBody = {
      ...rest,
      recs: recsDigest(
        t.ids,
        t.ids.map(id => sigs.get(id)!),
        t.recs,
        t.packed
      ),
    }
    t.cp = signCheckpoint(c2, author, RULES_VERSION)
    const json = JSON.stringify(t)
    // Served in parts of the size it had (a server's checkpoint spans more than one).
    const part = served.chunk(room, 0)!.data.length
    const parts = Math.ceil(json.length / part)
    served.chunk = (r, at) =>
      r === room && at < parts ? { n: parts, data: json.slice(at * part, (at + 1) * part) } : null
    await joinWithCode(clock, a, room, b)
    await pump(
      clock,
      () => {
        const s = checkpoints.verifyState(cx(b), room)
        return s !== null && typeof s === 'object'
      },
      'verification ended',
      60_000
    )
    expect(checkpoints.verifyState(cx(b), room)).toEqual({
      mismatch: { signer: a.node.ik, dev: t.cp.dev, first: t.ids[k] },
    })
    expect(b.servers.views.view(room)?.name).toBe('Big 11')
    await pump(
      clock,
      async () =>
        (await a.servers.reports.reportsOf(room)).some(
          r => r.from === b.node.ik && r.about.kind === 'member' && r.reason === 'checkpoint'
        ),
      'the report arrived',
      60_000
    )
  }, 120_000)

  test('an older peer is never asked for a checkpoint and never sent one', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await member(hub, 'Alice', clock)
    const b = await member(hub, 'Bob', clock)
    // Bob's heads lose their caps, and he never asks.
    const send = (s: Session) => {
      const out = s.send.bind(s)
      s.send = (x: Message) => {
        if (x.t === 'scpq') return Promise.resolve()
        if (x.t === 'sheads') {
          const { caps: _c, ...rest } = x
          return out(rest as Message)
        }
        return out(x)
      }
    }
    ;(b.node as unknown as { exts: unknown[] }).exts.unshift({
      attach: send,
      ready: () => {},
    } as never)
    const room = await server(clock, a, 8)
    const served = servingOf(a)
    const chunk = served.chunk
    let asked = 0
    served.chunk = (r, at) => {
      asked++
      return chunk(r, at)
    }
    await joinWithCode(clock, a, room, b)
    expect(checkpoints.verifyState(cx(b), room)).toBeNull()
    expect(b.servers.views.view(room)?.name).toBe('Big 7')
    expect(asked).toBe(0)
  }, 120_000)
})
