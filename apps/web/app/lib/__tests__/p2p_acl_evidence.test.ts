import { describe, expect, test } from 'bun:test'
import { Equiv, Hdrs, orphanDrops } from '../p2p/acl/equivocation'
import { EMPTY, Ix } from '../p2p/acl/reach'
import type { AclEv } from '../p2p/acl/rules'
import { genCase } from './acl_model_rules2/gen'
import { prodReplica } from './p2p_acl_world'

// Device fork points come from the evidence groups the index keeps as events are indexed. For
// every set an evaluation reads (each admitted event's past, the whole index, and the index with
// the orphan rule's headers), they equal a pass over every device's events, in the same order.

// The pass over every device's events and headers.
const scanned = (ix: Ix, mS: Uint8Array | null, H: Hdrs | null) => {
  const F = new Map<string, number>()
  const inS = (i: number) => mS === null || mS[i] === 1
  const low = (dev: string, m: number) => {
    if (m < (F.get(dev) ?? Infinity)) F.set(dev, m)
  }
  const devEvidence = (dev: string, es: readonly number[], hs: readonly number[]) => {
    const bySeq = new Set<number>()
    const byPrev = new Map<string, number>()
    const one = (e: AclEv) => {
      if (bySeq.has(e.seq)) low(dev, e.seq)
      else bySeq.add(e.seq)
      const pk = e.aprev ?? ''
      const s2 = byPrev.get(pk)
      if (s2 !== undefined) {
        low(dev, Math.min(e.seq, s2))
        byPrev.set(pk, Math.min(s2, e.seq))
      } else byPrev.set(pk, e.seq)
    }
    for (const k of hs) one(H!.list[k].ev)
    for (const i of es) if (inS(i)) one(ix.ev[i])
  }
  for (const [dev, es] of ix.byDev) devEvidence(dev, es, H?.byDev.get(dev) ?? EMPTY)
  if (H) for (const [dev, hs] of H.byDev) if (!ix.byDev.has(dev)) devEvidence(dev, EMPTY, hs)
  for (const p of ix.proofEv) {
    if (!inS(p)) continue
    const { x, y } = ix.ev[p].c as unknown as {
      x: { dev: string; seq: number }
      y: { seq: number }
    }
    low(x.dev, Math.min(x.seq, y.seq))
  }
  return [...F]
}

const kept = (ix: Ix, mS: Uint8Array | null, H: Hdrs | null) => {
  const eq = new Equiv(ix, mS)
  eq.hdrs = H
  eq.forkPoints()
  return [...eq.F]
}

const check = (seed: number, opts: Parameters<typeof genCase>[1]) => {
  const pr = prodReplica(genCase(seed, opts).w)
  const ix = pr.acl.ix
  const fails: string[] = []
  let forked = 0
  const one = (what: string, mS: Uint8Array | null, H: Hdrs | null = null) => {
    const want = scanned(ix, mS, H)
    if (want.length) forked++
    const got = kept(ix, mS, H)
    if (JSON.stringify(got) !== JSON.stringify(want))
      fails.push(`seed ${seed} ${what}: ${JSON.stringify(got)} want ${JSON.stringify(want)}`)
  }
  for (let i = 0; i < ix.n; i++) {
    const { bits } = ix.closure(ix.ev[i].ap)
    const mS = new Uint8Array(ix.n)
    for (let x = 0; x < ix.n; x++) if ((bits[x >>> 5] >>> (x & 31)) & 1) mS[x] = 1
    one(`St(${ix.ids[i]})`, mS)
  }
  one('S', null)
  const drops = orphanDrops([...pr.order], pr.state(), pr, [], new Set<string>())
  if (drops.size) {
    const keep = [...pr.order].filter(id => !drops.has(id))
    const sub = Ix.of(keep, pr)
    const H = new Hdrs(
      sub,
      [...drops].map(id => ({ ev: pr.ev(id), rec: pr.rec(id) }))
    )
    const want = scanned(sub, null, H)
    const got = kept(sub, null, H)
    if (JSON.stringify(got) !== JSON.stringify(want))
      fails.push(`seed ${seed} headers: ${JSON.stringify(got)} want ${JSON.stringify(want)}`)
  }
  return { fails, forked }
}

describe('incremental fork points', () => {
  test('equivocating universes: every set an evaluation reads', () => {
    const fails: string[] = []
    let forked = 0
    for (let s = 1; s <= 500; s++) {
      const r = check(3_000_000 + s, { equivocation: true, maxAdv: 14 })
      fails.push(...r.fails)
      forked += r.forked
      if (fails.length > 5) break
    }
    expect(fails).toEqual([])
    expect(forked).toBeGreaterThan(100)
  }, 600_000)

  test('honest universes: no groups', () => {
    for (let s = 1; s <= 100; s++) {
      const pr = prodReplica(genCase(s).w)
      const r = check(s, {})
      expect(r.fails).toEqual([])
      if (!r.forked) expect(pr.acl.ix.evidence.groups).toEqual([])
    }
  }, 600_000)
})
