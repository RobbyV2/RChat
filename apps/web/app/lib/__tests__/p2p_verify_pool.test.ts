import { describe, expect, test } from 'bun:test'
import { RULES_TEXT_ONLY, RULES_VERSION } from '../p2p/acl/rules'
import { recsDigest, signCheckpoint, type CheckpointBody } from '../p2p/acl/checkpoint'
import { AclRoom, IMPL } from '../p2p/acl_room'
import { b64u } from '../p2p/canonical'
import { claimedId2, sigJobs, validate2, validateMany, type WireV2 } from '../p2p/event_v2'
import { newKeyPair, runSigJob, type SigJob } from '../p2p/keys'
import {
  POOL_MIN,
  poolSize,
  verifyPool,
  type Verified,
  type VerifyWorker,
} from '../p2p/verify_pool'
import { rivalKey } from './p2p_net'
import { ServerWorld } from './p2p_server_world'

// A worker that answers as the app's worker does, a turn later, or fails as told.
const fakeWorker = (how: 'ok' | 'err' | 'crash', seen: number[]) => {
  const w: VerifyWorker = {
    onmessage: null,
    onerror: null,
    terminate: () => {},
    postMessage: m => {
      const { id, jobs } = (m as { verify: { id: number; jobs: SigJob[] } }).verify
      seen.push(jobs.length)
      queueMicrotask(() => {
        if (how === 'crash') return w.onerror?.(new Error('gone'))
        const data: Verified =
          how === 'err'
            ? { verified: { id, err: 'no module' } }
            : { verified: { id, ok: jobs.map(runSigJob) } }
        w.onmessage?.({ data })
      })
    },
  }
  return w
}

// A rules-6 room with control events, messages and seals, and some of them spoiled.
const batch = () => {
  const w = ServerWorld.create('O', { rules: RULES_VERSION })
  const ch = w.channel('O')
  w.join('O', 'M')
  for (let i = 0; i < 120; i++) w.ok(i % 2 ? 'O' : 'M', 'msg', { body: `m${i}`, ch })
  for (let i = 0; i < 50; i++) w.ok(i % 2 ? 'O' : 'M', 'mark')
  const wires = [...w.wires.entries()].filter(([id]) => id !== w.srv).map(([, x]) => x)
  const flip = (s: string) => s.slice(0, -2) + (s.at(-2) === 'A' ? 'B' : 'A') + s.at(-1)
  const spoiled: WireV2[] = []
  for (const x of wires.slice(0, 6)) spoiled.push({ ...x, sig: flip(x.sig) })
  for (const x of wires.filter(x => x.isig).slice(0, 6)) spoiled.push({ ...x, isig: flip(x.isig!) })
  const rival = rivalKey(w.who('M').ik, newKeyPair())
  for (const x of wires.filter(x => x.isig && x.ev.a === w.who('M').a).slice(0, 3))
    spoiled.push({ ...x, ikh: b64u(rival.key) })
  spoiled.push({ ev: wires[0].ev, c: { other: 1 }, sig: wires[0].sig } as unknown as WireV2)
  return { w, raws: [...wires, ...spoiled, 'not an event', null] as unknown[] }
}

describe('batch verification', () => {
  test('a batch validates as validate2 does one by one, whether its signatures run here or across workers', async () => {
    const { w, raws } = batch()
    const one = raws.map(raw => validate2(raw, w.srv, RULES_VERSION))
    expect(one.filter(v => v.ok).length).toBeGreaterThan(60)
    expect(one.filter(v => !v.ok).length).toBeGreaterThan(15)
    const items = raws.map(raw => ({ raw, srv: w.srv, rules: RULES_VERSION }))
    const here = await validateMany(items, async jobs => jobs.map(runSigJob))
    const seen: number[] = []
    const pool = verifyPool(() => fakeWorker('ok', seen), 3)
    const spread = await validateMany(items, jobs => pool.verify(jobs))
    const okOf = (vs: typeof one) => vs.map(v => (v.ok ? v.id : false))
    expect(okOf(here)).toEqual(okOf(one))
    expect(okOf(spread)).toEqual(okOf(one))
    expect(seen.length).toBe(3)
    // Earlier rules carry no identity signature: one job an event.
    const four = ServerWorld.create('O', { rules: RULES_TEXT_ONLY })
    const id = four.channel('O')
    const msg = four.ok('O', 'msg', { body: 'x', ch: id })
    expect(sigJobs(msg.id, msg.wire).map(j => j.kind)).toEqual(['ed25519'])
    const mark = w.ok('M', 'mark')
    expect(sigJobs(mark.id, mark.wire).map(j => j.kind)).toEqual(['ed25519', 'h1'])
  })

  test('small batches run here; a part whose worker fails or answers an error runs here', async () => {
    const { raws, w } = batch()
    const jobs = raws.flatMap(raw => {
      const v = validate2(raw, w.srv, RULES_VERSION)
      return v.ok ? sigJobs(v.id, v.wire) : []
    })
    expect(jobs.length).toBeGreaterThan(2 * POOL_MIN)
    const want = jobs.map(runSigJob)
    const seen: number[] = []
    const small = verifyPool(() => fakeWorker('ok', seen), 4)
    expect(await small.verify(jobs.slice(0, POOL_MIN - 1))).toEqual(want.slice(0, POOL_MIN - 1))
    expect(seen).toEqual([])
    let made = 0
    const kinds = ['ok', 'crash', 'err'] as const
    const mixed = verifyPool(() => fakeWorker(kinds[made++ % 3], seen), 3)
    expect(await mixed.verify(jobs)).toEqual(want)
    // The crashed one isn't asked again.
    expect(await mixed.verify(jobs)).toEqual(want)
    expect(made).toBe(3)
    mixed.end()
    expect(await mixed.verify(jobs)).toEqual(want)
    expect([poolSize(1), poolSize(2), poolSize(4), poolSize(32), poolSize(undefined)]).toEqual([
      1, 1, 3, 4, 1,
    ])
  })

  test('the evaluator checks a batch and a checkpoint across the pool as it does alone', async () => {
    const { w, raws } = batch()
    const alone = w.room.checkWires(raws)
    const seen: number[] = []
    const pool = verifyPool(() => fakeWorker('ok', seen), 3)
    const spread = await w.room.checkWiresBy(raws, jobs => pool.verify(jobs))
    expect(spread.map(v => (v.ok ? v.id : v.later))).toEqual(
      alone.map(v => (v.ok ? v.id : v.later))
    )
    expect(seen.length).toBeGreaterThan(0)
    // A checkpoint's events, checked at once before its first step.
    const O = w.who('O')
    const s = w.room.checkpointForm(Object.fromEntries([...w.wires].map(([id, x]) => [id, x.sig])))!
    const { form, sum } = s
    const body: CheckpointBody = {
      v: 2,
      srv: w.srv,
      frontier: form.frontier,
      count: form.count,
      recs: form.digests.recs,
      front: form.digests.front,
      hdrs: form.digests.hdrs,
      sum,
      impl: IMPL,
      signer: O.a,
      dev: O.dev,
    }
    const cp = signCheckpoint(body, O, RULES_VERSION)
    const t = JSON.parse(
      JSON.stringify({
        cp,
        events: form.order.map(id => w.wires.get(id)!),
        ids: form.ids,
        recs: form.recs,
        packed: form.packed,
        front: form.front,
      })
    )
    const j = new AclRoom(w.srv, { agreed: w.agreed, local: w.local })
    expect(j.adoptCheckpoint(t)).toBeNull()
    const before = seen.length
    await j.preverify(jobs => pool.verify(jobs))
    expect(seen.length).toBeGreaterThan(before)
    let done = null
    while (!done) done = j.verifyStep(w.now, 7)
    expect(done.state).toBe('verified')
    // An owner who vouches for an event with a spoiled signature: found as it is one by one.
    const k = t.events.length - 1
    const events: WireV2[] = t.events.map((e: WireV2, i: number) =>
      i === k ? { ...e, sig: e.sig.replace(/^./, c => (c === 'A' ? 'B' : 'A')) } : e
    )
    const sigs = new Map(events.map(e => [claimedId2(e), e.sig]))
    const lied = {
      ...body,
      recs: recsDigest(
        t.ids,
        t.ids.map((id: string) => sigs.get(id)!),
        t.recs,
        t.packed
      ),
    }
    const bad = { ...t, events, cp: signCheckpoint(lied, O, RULES_VERSION) }
    const j2 = new AclRoom(w.srv, { agreed: w.agreed, local: w.local })
    expect(j2.adoptCheckpoint(bad)).toBeNull()
    await j2.preverify(jobs => pool.verify(jobs))
    done = null
    while (!done) done = j2.verifyStep(w.now, 7)
    expect(typeof done.state === 'object' && 'mismatch' in done.state).toBe(true)
  })
})
