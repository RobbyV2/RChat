import { describe, expect, test } from 'bun:test'
import { AclState } from '../p2p/acl/cache'
import { evaluate } from '../p2p/acl/eval'
import { P, rkey, type AclEv, type Rank } from '../p2p/acl/rules'
import { genCase } from './acl_model_rules2/gen'
import { AclWorld, devOwner, diffModelWorld, evalSummary } from './p2p_acl_world'
import { prng } from './p2p_net'

// The second exact head-path case: an arrival that is no deny, with no deny and no event of its
// own identity concurrent with it, and on whose past the current state agrees with St(e), joins
// the current state without a re-run, and the state equals one evaluated from scratch.

let t = 1000
const ts = () => (t += 1)

const world = () => {
  const w = new AclWorld()
  w.genesis('O1', ['O'], P.Invite)
  for (const d of ['B1', 'T1', 'U1', 'V1']) {
    w.ok('O1', 'add', { to: devOwner(d) }, { ts: ts() })
    w.ok(d, 'join', {}, { ts: ts() })
  }
  w.ok('V2', 'device_add', {}, { ts: ts() })
  return w
}

// The world's events appended one by one to a fresh state, read after each: the final state and
// how many arrivals took each path.
const replay = (w: AclWorld) => {
  const st = new AclState(w.ref)
  for (const id of w.ref.order) {
    st.append(id)
    st.state()
  }
  expect(evalSummary(st.state())).toBe(evalSummary(evaluate(w.ref.order, w.ref)))
  return st.stats
}

describe('the second head-path case', () => {
  test('marks and a profile from partial views take it and equal the re-run', () => {
    const w = world()
    const H = w.heads()
    w.ok('B1', 'mark', {}, { ap: H, ts: ts() })
    w.ok('T1', 'profile', { name: 1 }, { ap: H, ts: ts() })
    w.ok('U1', 'mark', {}, { ap: H, ts: ts() })
    expect(replay(w).conc).toBeGreaterThanOrEqual(2)
  })

  test("a concurrent deny, or a concurrent event of the arrival's own identity, forces the re-run", () => {
    const w = world()
    const H = w.heads()
    w.ok('O1', 'kick', { to: devOwner('T1') }, { ap: H, ts: ts() })
    w.ok('B1', 'mark', {}, { ap: H, ts: ts() })
    expect(replay(w).conc).toBe(0)
    const w2 = world()
    const Q = w2.heads()
    w2.ok('V1', 'mark', {}, { ap: Q, ts: ts() })
    w2.ok('V2', 'mark', {}, { ap: Q, ts: ts() })
    expect(replay(w2).conc).toBe(0)
  })

  test('the marks and profiles of a gossiping server mostly take it', () => {
    const rand = prng(3)
    const w = world()
    const devs = ['O1', 'B1', 'T1', 'U1', 'V1']
    for (let i = 0; i < 400; i++) {
      const recent = w.ref.order.slice(-8)
      const ap = [
        ...new Set(
          Array.from(
            { length: 1 + Math.floor(rand() * 3) },
            () => recent[Math.floor(rand() * recent.length)]
          )
        ),
      ]
      const d = devs[Math.floor(rand() * devs.length)]
      if (rand() < 0.75) w.act(d, 'mark', {}, { ap, ts: ts() })
      else w.act(d, 'profile', { name: Math.floor(rand() * 3) }, { ap, ts: ts() })
    }
    const s = replay(w)
    expect(s.conc).toBeGreaterThan(s.full)
  })
})

// A gossiping server where denies and grants now and then land among concurrent non-causes.
const busy = (seed: number) => {
  const rand = prng(seed)
  const pick = <T>(xs: readonly T[]) => xs[Math.floor(rand() * xs.length)]
  const w = world()
  const low = w.ok('O1', 'role_create', { pos: 2, bits: P.Kick | P.Invite }, { ts: ts() }).id
  const high = w.ok('O1', 'role_create', { pos: 6, bits: P.Kick | P.Invite }, { ts: ts() }).id
  w.ok('O1', 'assign', { to: devOwner('B1'), role: low }, { ts: ts() })
  const devs = ['O1', 'B1', 'T1', 'U1', 'V1', 'V2']
  const who = ['B1', 'T1', 'U1', 'V1']
  for (let i = 0; i < 40; i++) {
    const recent = w.ref.order.slice(-8)
    const ap =
      rand() < 0.3
        ? undefined
        : [...new Set(Array.from({ length: 1 + Math.floor(rand() * 3) }, () => pick(recent)))]
    const d = pick(devs)
    const u = rand()
    const o = ap ? { ap, ts: ts() } : { ts: ts() }
    if (u < 0.4) w.act(d, 'mark', {}, o)
    else if (u < 0.52) w.act(d, 'profile', { name: Math.floor(rand() * 3) }, o)
    else if (u < 0.6) w.act('O1', 'assign', { to: devOwner(pick(who)), role: pick([low, high]) }, o)
    else if (u < 0.7) w.act(pick(['O1', 'B1']), 'kick', { to: devOwner(pick(who)) }, o)
    else if (u < 0.76)
      w.act('O1', 'revoke', { to: devOwner(pick(who)), role: pick([low, high]) }, o)
    else if (u < 0.84) {
      // A kick by B and, beside it, T promoted above B: what follows from either side.
      const H = w.heads()
      w.act('B1', 'kick', { to: devOwner('T1') }, { ap: H, ts: ts() })
      w.act('O1', 'assign', { to: devOwner('T1'), role: high }, { ap: H, ts: ts() })
    } else if (u < 0.9) {
      // V's two devices each introduce one more, side by side (an identity fork).
      const H = w.heads()
      w.act('V1', 'device_add', {}, { ap: H, ts: ts() })
      w.act('V2', 'mark', {}, { ap: H, ts: ts() })
    } else w.act(d, 'add', { to: pick(['N', 'M', 'Z']) }, o)
  }
  return w
}

type Ok = (this: AclState, e: AclEv, bits: Uint32Array) => boolean
const proto = AclState.prototype as unknown as { concurrentOk: Ok }

// The case widened as the model's mutants widen it.
const mutant = (what: 'deny' | 'sameid'): Ok =>
  function (this: AclState, e, bits) {
    const self = this as unknown as { cx: AclState['cx']; ix: AclState['ix']; fe: never }
    if (self.cx.rec(e.id).cls === 'D' || e.t === 'genesis') return false
    const ix = self.ix
    const fe = (
      this as unknown as {
        fe: {
          X: Uint8Array
          tail: Uint8Array
          cutOrd: number[]
          cutRank: (Rank | undefined)[]
          isEffI(x: number): boolean
        }
      }
    ).fe
    const inC = (x: number) => ((bits[x >>> 5] >>> (x & 31)) & 1) === 1
    for (let x = 0; x < ix.n; x++) {
      if (inC(x)) continue
      if (what !== 'sameid' && ix.ev[x].a === e.a) return false
      if (what !== 'deny' && ix.isD[x]) return false
    }
    const st = this.stateOf(e.ap)
    const key = (r: Rank | undefined) => (r === undefined ? '' : rkey(r))
    for (let x = 0; x < ix.n; x++) {
      if (!inC(x)) continue
      const id = ix.ids[x]
      if (
        (fe.X[x] === 1) !== st.X.has(id) ||
        (fe.tail[x] === 1) !== st.tail.has(id) ||
        fe.isEffI(x) !== st.eff.has(id) ||
        key(fe.cutOrd[x] >= 0 ? fe.cutRank[x] : undefined) !== key(st.cut.get(id))
      )
        return false
    }
    return true
  }

// Universes whose incremental state differs from a batch evaluation.
const differing = (seeds: number) => {
  let n = 0
  for (let s = 1; s <= seeds; s++) {
    const w = busy(s)
    const st = new AclState(w.ref)
    for (const id of w.ref.order) {
      st.append(id)
      st.state()
    }
    if (evalSummary(st.state()) !== evalSummary(evaluate(w.ref.order, w.ref))) n++
  }
  return n
}

// Model universes (the rules-2 generator, plain and equivocating) whose production replay differs
// from the model.
const modelDiffering = (seeds: number) => {
  let n = 0
  for (let s = 1; s <= seeds && n < 3; s++) {
    if (diffModelWorld(genCase(s).w).length) n++
    if (diffModelWorld(genCase(1_000_000 + s, { equivocation: true, maxAdv: 14 }).w).length) n++
  }
  return n
}

const withMutant = <T>(what: 'deny' | 'sameid', fn: () => T) => {
  const real = proto.concurrentOk
  proto.concurrentOk = mutant(what)
  try {
    return fn()
  } finally {
    proto.concurrentOk = real
  }
}

describe('mutants of the second case are caught', () => {
  test('the case as built: no gossiping universe differs from a batch evaluation', () => {
    expect(differing(300)).toBe(0)
  }, 600_000)

  test('fast-h2-deny (concurrent denies let in): a gossiping universe differs', () => {
    expect(withMutant('deny', () => differing(300))).toBeGreaterThan(0)
  }, 600_000)

  test("fast-h2-sameid (concurrent events of the arrival's identity let in): the model differs", () => {
    expect(withMutant('sameid', () => modelDiffering(300))).toBeGreaterThan(0)
  }, 600_000)
})
