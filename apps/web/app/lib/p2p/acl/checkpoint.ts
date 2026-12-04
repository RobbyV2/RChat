import { sha256, sha256Parts } from '../../crypto/hash'
import { b64u, fromB64u, utf8 } from '../canonical'
import {
  hybridKeyOf,
  hybridSign,
  identityTexts,
  isHybridSig,
  isKeyId,
  pinDigest,
  sign,
  verify,
  verifyHybridSig,
  type KeyPair,
} from '../keys'
import type { AclState } from './cache'
import type { EvalResult, RSet } from './facts'
import { bitsIn, CB, ordRank, ordsIn, packedResult, type Bits, type Packed } from './packed'
import type { Ix } from './reach'
import { quantumRules, rkey, type Cls, type Owner, type Rank, type Rec } from './rules'

// The checkpoint artifact: what an owner's device signs so a joiner can show a server's state
// before it has admitted the history itself. It changes no rule and no result. Every event of
// C(frontier) travels with its admission record and its admission state St(e), packed as the
// difference from the frontier state on B(e) (the frontier state travels once). That form is the
// same on every honest replica whatever order it admitted the events in, so the signer builds it
// per checkpoint from its recorded states, and verification compares only in this form (a store's
// own packing depends on its admission order and is never compared). Ids travel as positions in
// the id order of C(frontier), as deltas.

export const CHECKPOINT_TAG = 'rchat-p2p-checkpoint2\0'

// St(e) packed against the frontier state: the positions of B(e) whose membership in each set
// differs from the frontier state's (deltas), and St(e)'s fork maps.
export interface CpPacked {
  v: number[]
  e: number[]
  x: number[]
  rf: number[]
  pc: number[]
  F: [string, number][]
  FI: [string, number][]
}

// The frontier state's sets (deltas of positions), carried once; cuts as [position, rank key].
export interface CpFront {
  void: number[]
  eff: number[]
  X: number[]
  RF: number[]
  PC: number[]
  tail: number[]
  cut: [number, string][]
}

export interface Checkpoint {
  v: 2
  srv: string
  // The heads of C(frontier), sorted, and |C(frontier)|.
  frontier: string[]
  count: number
  // Digests: of (id, record, packed St(e)) over C(frontier) in id order; of the frontier state's
  // sets; of the kept headers; of the summary of Eval(C(frontier)).
  recs: string
  front: string
  hdrs: string
  sum: string
  // The signer's evaluator version: a difference across versions is a bug report.
  impl: number
  signer: string
  dev: string
  sig: string
  // In a server of rules 6, the signing owner's hybrid signature and key, whose digest is the
  // owner's genesis entry `ikd`: a joiner trusts what it adopts under that key.
  isig?: string
  ikh?: string
}

export type CheckpointBody = Omit<Checkpoint, 'sig' | 'isig' | 'ikh'>

// A checkpoint signed by the owner's device, and from rules 6 by the owner's identity.
export const signCheckpoint = (
  c: CheckpointBody,
  author: { ik: KeyPair; dk: KeyPair },
  rules: unknown
): Checkpoint => {
  const bytes = signedBytes(c)
  const cp: Checkpoint = { ...c, sig: b64u(sign(author.dk.sk, bytes)) }
  if (quantumRules(rules)) {
    cp.isig = b64u(hybridSign(author.ik.sk, bytes))
    cp.ikh = identityTexts(author.ik).h
  }
  return cp
}

// An event's admission record without its admission state. Infinite ranks travel as +-2^53.
export interface CpRecord {
  k: Rank
  cls: Cls
  self: boolean
  exempt: boolean
  depth: number
  epoch: string
  pool: string[] | null
}

// What travels to a joiner: the checkpoint, the events in an order they can be admitted in, and
// by position in id order: the ids, each one's record and packed state; the frontier state.
export interface Transfer<W = unknown> {
  cp: Checkpoint
  events: W[]
  ids: string[]
  recs: CpRecord[]
  packed: CpPacked[]
  front: CpFront
}

// The signer's pass, before signing: the transfer without its signature and events (`order`:
// the ids in the signer's admission order).
export interface CpForm {
  frontier: string[]
  count: number
  order: string[]
  ids: string[]
  recs: CpRecord[]
  packed: CpPacked[]
  front: CpFront
  digests: { recs: string; front: string; hdrs: string }
}

const BIG = 2 ** 53
const rankOut = (r: Rank): Rank => [
  r[0] === Infinity ? BIG : r[0] === -Infinity ? -BIG : r[0],
  r[1],
]
export const rankIn = (r: Rank): Rank => [
  r[0] === BIG ? Infinity : r[0] === -BIG ? -Infinity : r[0],
  r[1],
]

const digest = (s: string) => b64u(sha256(utf8(s)))
const byKey = (a: [string, number], b: [string, number]) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)

// Positions as deltas, and back.
export const deltas = (ps: number[]) => {
  ps.sort((a, b) => a - b)
  const out = new Array<number>(ps.length)
  for (let i = 0; i < ps.length; i++) out[i] = i ? ps[i] - ps[i - 1] : ps[i]
  return out
}
export const undeltas = (ds: readonly number[]) => {
  const out = new Array<number>(ds.length)
  let at = 0
  for (let i = 0; i < ds.length; i++) out[i] = at = i ? at + ds[i] : ds[i]
  return out
}

export const recordOf = (r: Rec): CpRecord => ({
  k: rankOut(r.k),
  cls: r.cls,
  self: r.self,
  exempt: r.exempt,
  depth: r.depth,
  epoch: r.epoch,
  pool: r.pool ? [...r.pool] : null,
})
const recordKey = (r: CpRecord) =>
  JSON.stringify([rkey(r.k), r.cls, r.self, r.exempt, r.depth, r.epoch, r.pool])
const packKey = (p: CpPacked) => JSON.stringify([p.v, p.e, p.x, p.rf, p.pc, p.F, p.FI])
export const sameEntry = (a: CpRecord, ap: CpPacked, b: CpRecord, bp: CpPacked) =>
  recordKey(a) === recordKey(b) && packKey(ap) === packKey(bp)

// The records digest: by position in id order, each event's id and its wire's signature (so the
// signer answers for every wire it serves), record and packed state.
export const recsDigest = (
  ids: readonly string[],
  sigs: readonly string[],
  recs: readonly CpRecord[],
  packed: readonly CpPacked[]
) => {
  const h = sha256Parts()
  for (let i = 0; i < ids.length; i++)
    h.update(utf8(`${ids[i]}:${sigs[i]}=${recordKey(recs[i])}|${packKey(packed[i])}\n`))
  return b64u(h.digest())
}
export const frontDigest = (f: CpFront) => digest(JSON.stringify(f))
export const hdrsDigest = (ids: readonly string[]) => digest(JSON.stringify([...ids].sort()))
export const sumDigest = (canonical: string) => digest(canonical)

// The bytes signed: the tag, then the content in a fixed order.
export const signedBytes = (c: CheckpointBody) =>
  utf8(
    CHECKPOINT_TAG +
      JSON.stringify([
        c.v,
        c.srv,
        c.frontier,
        c.count,
        c.recs,
        c.front,
        c.hdrs,
        c.sum,
        c.impl,
        c.signer,
        c.dev,
      ])
  )

// Positions set in `a` and not in `b` or the other way round, among the indices `set` holds.
function diffBits(set: Bits, a: Bits, b: Bits, len: number, pos: Int32Array, out: number[]) {
  for (let k = 0; k * CB < len; k++) {
    const s = set[k]
    const x = a[k]
    const y = b[k]
    if (!s || x === y) continue
    for (let w = 0; w < s.length; w++) {
      let m = s[w] & ((x ? x[w] : 0) ^ (y ? y[w] : 0))
      while (m) {
        const t = m & -m
        out.push(pos[(k << 11) | (w << 5) | (31 - Math.clz32(t))])
        m ^= t
      }
    }
  }
  return deltas(out)
}

// The positions where St(e)'s set `a` and the frontier's on B(e) differ; `fl`: the frontier's
// members by index, ascending (those of B(e) are below e's index).
function diffIds(
  ix: Ix,
  i: number,
  a: RSet<string>,
  f: RSet<string>,
  fl: Int32Array,
  pos: Int32Array
) {
  const out: number[] = []
  for (const x of a) if (!f.has(x)) out.push(pos[ix.at.get(x)!])
  const floor = ix.ancFloor(i) << 5
  for (const j of fl) {
    if (j >= i) break
    if ((j < floor || ix.has(i, j)) && !a.has(ix.ids[j])) out.push(pos[j])
  }
  return deltas(out)
}

// A frontier set's members by index, ascending.
const byIndex = (ix: Ix, f: RSet<string>) => Int32Array.from([...f].map(x => ix.at.get(x)!)).sort()

// St(e) of the event at index `i` packed against the frontier state `pf` (`fl`: its RF and PC by
// index).
export function packAt(
  ix: Ix,
  i: number,
  pe: Packed,
  pf: Packed,
  fl: { rf: Int32Array; pc: Int32Array },
  pos: Int32Array
): CpPacked {
  return {
    v: diffBits(pe.set, pe.V, pf.V, pe.len, pos, []),
    e: diffBits(pe.set, pe.E, pf.E, pe.len, pos, []),
    x: diffBits(pe.set, pe.X, pf.X, pe.len, pos, []),
    rf: diffIds(ix, i, pe.RF, pf.RF, fl.rf, pos),
    pc: diffIds(ix, i, pe.PC, pf.PC, fl.pc, pos),
    F: [...pe.F].sort(byKey),
    FI: [...pe.FI].sort(byKey),
  }
}

const posList = (b: Bits, pos: Int32Array) => deltas(Array.from(bitsIn(b), i => pos[i]))

export function frontOf(ix: Ix, pf: Packed, cut: Packed['cut'] & object, pos: Int32Array): CpFront {
  return {
    void: posList(pf.V, pos),
    eff: posList(pf.E, pos),
    X: posList(pf.X, pos),
    RF: deltas([...pf.RF].map(x => pos[ix.at.get(x)!])),
    PC: deltas([...pf.PC].map(x => pos[ix.at.get(x)!])),
    tail: posList(pf.T, pos),
    cut: Array.from(ordsIn(cut), ([i, o]): [number, string] => [pos[i], rkey(ordRank(o))]).sort(
      (a, b) => a[0] - b[0]
    ),
  }
}

// Positions in id order of the index's events, by index.
export function positions(ix: Ix) {
  const n = ix.n
  const byId = Array.from({ length: n }, (_, i) => i).sort((a, b) =>
    ix.ids[a] < ix.ids[b] ? -1 : ix.ids[a] > ix.ids[b] ? 1 : 0
  )
  const pos = new Int32Array(n)
  for (let p = 0; p < n; p++) pos[byId[p]] = p
  return { pos, ids: byId.map(i => ix.ids[i]) }
}

// The heads of the index: the events no other event names as a parent.
export function headsOf(ix: Ix) {
  const cited = new Uint8Array(ix.n)
  for (let i = 0; i < ix.n; i++) for (const p of ix.ev[i].ap) cited[ix.at.get(p) ?? i] = 1
  const out: string[] = []
  for (let i = 0; i < ix.n; i++) if (!cited[i]) out.push(ix.ids[i])
  return out.sort()
}

// The frontier state's form over the whole index.
export function frontForm(acl: AclState, pos: Int32Array) {
  const pf = acl.packedOf(acl.state())
  return { pf, front: frontOf(acl.ix, pf, pf.cut ?? pf.recut!(), pos) }
}

// The signer's pass over every recorded state of the index (C(frontier) is the whole index: the
// signer holds no header). `rec`: the admission records; `sig`: each event's wire signature.
export function formOf(
  acl: AclState,
  rec: (id: string) => Rec,
  sig: (id: string) => string
): CpForm {
  const ix = acl.ix
  const { pos, ids } = positions(ix)
  const { pf, front } = frontForm(acl, pos)
  const recs = new Array<CpRecord>(ix.n)
  const packed = new Array<CpPacked>(ix.n)
  const fl = { rf: byIndex(ix, pf.RF), pc: byIndex(ix, pf.PC) }
  for (let i = 0; i < ix.n; i++) {
    const r = rec(ix.ids[i])
    recs[pos[i]] = recordOf(r)
    packed[pos[i]] = packAt(ix, i, acl.packedOf(r.local), pf, fl, pos)
  }
  return {
    frontier: headsOf(ix),
    count: ix.n,
    order: ix.ids.slice(0, ix.n),
    ids,
    recs,
    packed,
    front,
    digests: {
      recs: recsDigest(ids, ids.map(sig), recs, packed),
      front: frontDigest(front),
      hdrs: hdrsDigest([]),
    },
  }
}

// ----- Adoption -----

const FULL = new Uint32Array(CB >>> 5).fill(0xffffffff)

const bitsOfPos = (ps: readonly number[], idx: Int32Array): Bits => {
  const out: Bits = []
  for (const p of undeltas(ps)) {
    const i = idx[p]
    const k = i >>> 11
    const c = (out[k] ??= new Uint32Array(CB >>> 5))
    c[(i >>> 5) & 63] |= 1 << (i & 31)
  }
  return out
}

// The frontier state over the joiner's index (`idx`: index by position).
export interface FrontBits {
  V: Bits
  E: Bits
  X: Bits
  RF: RSet<string>
  PC: RSet<string>
}
export const frontBits = (f: CpFront, ids: readonly string[], idx: Int32Array): FrontBits => ({
  V: bitsOfPos(f.void, idx),
  E: bitsOfPos(f.eff, idx),
  X: bitsOfPos(f.X, idx),
  RF: new Set(undeltas(f.RF).map(p => ids[p])),
  PC: new Set(undeltas(f.PC).map(p => ids[p])),
})

// St(e) of the event at index `i` restored from its packed form: B(e) from the index, each status
// the frontier's on B(e) with the packed positions flipped (chunks wholly in B(e) that no position
// flips are the frontier's own).
export function restoredAt(
  ix: Ix,
  i: number,
  p: CpPacked,
  fb: FrontBits,
  ids: readonly string[],
  idx: Int32Array
): EvalResult {
  const floor = ix.ancFloor(i)
  const nw = (i + 31) >>> 5
  const set: Bits = []
  for (let k = 0; k * CB < i; k++) {
    const w0 = k << 6
    if (w0 + 64 <= floor) {
      set.push(FULL)
      continue
    }
    const c = new Uint32Array(CB >>> 5)
    for (let w = w0; w < Math.min(w0 + 64, nw); w++) c[w - w0] = ix.ancWord(i, w)
    set.push(c)
  }
  const status = (front: Bits, d: readonly number[]): Bits => {
    const flip = bitsOfPos(d, idx)
    const out: Bits = []
    for (let k = 0; k < set.length; k++) {
      const s = set[k]!
      const f = front[k]
      const x = flip[k]
      if (s === FULL && !x) {
        out.push(f)
        continue
      }
      const c = new Uint32Array(CB >>> 5)
      for (let w = 0; w < c.length; w++) c[w] = ((f ? f[w] : 0) ^ (x ? x[w] : 0)) & s[w]
      out.push(c)
    }
    return out
  }
  // B(e)'s part of the frontier's set with the packed ids flipped, looked up without being built.
  const inB = (x: string) => {
    const j = ix.at.get(x)
    return j !== undefined && j < i && ix.has(i, j)
  }
  const ofIds = (front: RSet<string>, d: readonly number[]): RSet<string> => {
    const flip = new Set(undeltas(d).map(q => ids[q]))
    const has = (x: string) => (front.has(x) && inB(x)) !== flip.has(x)
    let all: Set<string> | undefined
    const list = () => {
      if (all) return all
      all = new Set<string>()
      for (const x of front) if (has(x)) all.add(x)
      for (const x of flip) if (has(x)) all.add(x)
      return all
    }
    return {
      has,
      get size() {
        return list().size
      },
      [Symbol.iterator]: () => list()[Symbol.iterator](),
    }
  }
  const pk: Packed = {
    len: i,
    set,
    X: status(fb.X, p.x),
    T: [],
    V: status(fb.V, p.v),
    E: status(fb.E, p.e),
    cut: [],
    F: new Map(p.F),
    FI: new Map(p.FI),
    RF: ofIds(fb.RF, p.rf),
    PC: ofIds(fb.PC, p.pc),
  }
  return packedResult(ix, pk)
}

// ----- Checks -----

// `impl`: signed by another evaluator version (its records may differ without anyone lying: such
// a checkpoint is not taken).
export type CpRefusal =
  | 'shape'
  | 'impl'
  | 'srv'
  | 'signer'
  | 'sig'
  | 'frontier'
  | 'records'
  | 'front'
  | 'headers'
  | 'device'

const isStrs = (x: unknown): x is string[] =>
  Array.isArray(x) && x.every(v => typeof v === 'string')
const isNums = (x: unknown): x is number[] =>
  Array.isArray(x) && x.every(v => Number.isSafeInteger(v) && (v as number) >= 0)
const isPairs = (x: unknown) =>
  Array.isArray(x) &&
  x.every(
    p => Array.isArray(p) && p.length === 2 && typeof p[0] === 'string' && Number.isFinite(p[1])
  )
const CLS: readonly unknown[] = ['G', 'D', 'R', 'A']

const packedOk = (p: unknown) => {
  if (typeof p !== 'object' || p === null) return false
  const q = p as Partial<CpPacked>
  return [q.v, q.e, q.x, q.rf, q.pc].every(isNums) && isPairs(q.F) && isPairs(q.FI)
}
const recordOk = (r: unknown) => {
  if (typeof r !== 'object' || r === null) return false
  const q = r as Partial<CpRecord>
  return (
    Array.isArray(q.k) &&
    q.k.length === 2 &&
    Number.isFinite(q.k[0]) &&
    typeof q.k[1] === 'string' &&
    CLS.includes(q.cls) &&
    typeof q.self === 'boolean' &&
    typeof q.exempt === 'boolean' &&
    Number.isSafeInteger(q.depth) &&
    typeof q.epoch === 'string' &&
    (q.pool === null || isStrs(q.pool))
  )
}
const frontOk = (f: unknown) => {
  if (typeof f !== 'object' || f === null) return false
  const q = f as Partial<CpFront>
  return (
    [q.void, q.eff, q.X, q.RF, q.PC, q.tail].every(isNums) &&
    Array.isArray(q.cut) &&
    q.cut.every(
      c =>
        Array.isArray(c) && c.length === 2 && Number.isSafeInteger(c[0]) && typeof c[1] === 'string'
    )
  )
}
const cpOk = (c: unknown): c is Checkpoint => {
  if (typeof c !== 'object' || c === null) return false
  const q = c as Partial<Checkpoint>
  return (
    q.v === 2 &&
    typeof q.srv === 'string' &&
    isStrs(q.frontier) &&
    Number.isSafeInteger(q.count) &&
    [q.recs, q.front, q.hdrs, q.sum, q.signer, q.dev, q.sig].every(v => typeof v === 'string') &&
    [q.isig, q.ikh].every(v => v === undefined || typeof v === 'string') &&
    Number.isSafeInteger(q.impl)
  )
}

// A transfer as received: null unless every known field has its shape (other fields are left
// alone).
export function parseTransfer(x: unknown): Transfer | null {
  if (typeof x !== 'object' || x === null) return null
  const t = x as Partial<Transfer>
  if (
    !cpOk(t.cp) ||
    !Array.isArray(t.events) ||
    !isStrs(t.ids) ||
    !Array.isArray(t.recs) ||
    !Array.isArray(t.packed) ||
    !frontOk(t.front)
  )
    return null
  const n = t.ids.length
  if (t.events.length !== n || t.recs.length !== n || t.packed.length !== n) return null
  if (!t.recs.every(recordOk) || !t.packed.every(packedOk)) return null
  return t as Transfer
}

// The positions a transfer names are inside it.
const inRange = (t: Transfer) => {
  const n = t.ids.length
  const ok = (ds: readonly number[]) => !ds.length || undeltas(ds)[ds.length - 1] < n
  return (
    t.packed.every(p => ok(p.v) && ok(p.e) && ok(p.x) && ok(p.rf) && ok(p.pc)) &&
    [t.front.void, t.front.eff, t.front.X, t.front.RF, t.front.PC, t.front.tail].every(ok) &&
    t.front.cut.every(c => c[0] < n)
  )
}

// The checks before adopting, but the records digest (it takes the events' signatures) and the
// signing device (its binding and liveness): of this evaluator version, a genesis owner signed
// for server `srv` of `rules`, the signatures verify (from rules 6 the owner's under the key its
// genesis entry names), the ids are `count` in id order with the frontier among them, and the
// frontier state and headers match their digests.
export function checkTransfer(
  t: Transfer,
  owners: readonly Owner[],
  srv: string,
  impl: number,
  rules: unknown
): CpRefusal | null {
  const { cp } = t
  if (cp.impl !== impl) return 'impl'
  if (cp.srv !== srv) return 'srv'
  const owner = owners.find(o => o.ik === cp.signer)
  if (!owner) return 'signer'
  if (!isKeyId(cp.dev)) return 'sig'
  if (!signedBy(cp)) return 'sig'
  if (quantumRules(rules) && !ownerSigned(cp, owner)) return 'sig'
  const ids = t.ids
  for (let i = 1; i < ids.length; i++) if (ids[i - 1] >= ids[i]) return 'records'
  if (ids.length !== cp.count || !cp.frontier.every(f => bsearch(ids, f) >= 0)) return 'frontier'
  if (!inRange(t)) return 'records'
  if (frontDigest(t.front) !== cp.front) return 'front'
  if (cp.hdrs !== hdrsDigest([])) return 'headers'
  return null
}

const signedBy = ({ sig, ...rest }: Checkpoint) => {
  try {
    return verify(fromB64u(rest.dev), signedBytes(rest), fromB64u(sig))
  } catch {
    return false
  }
}

const ownerSigned = (cp: Checkpoint, owner: Owner) => {
  const key = hybridKeyOf(owner.ik, cp.ikh)
  try {
    return (
      !!key &&
      owner.ikd === pinDigest(key) &&
      isHybridSig(cp.isig) &&
      verifyHybridSig(key, signedBytes(cp), fromB64u(cp.isig))
    )
  } catch {
    return false
  }
}

export const bsearch = (xs: readonly string[], x: string) => {
  let lo = 0
  let hi = xs.length - 1
  while (lo <= hi) {
    const m = (lo + hi) >>> 1
    if (xs[m] === x) return m
    if (xs[m] < x) lo = m + 1
    else hi = m - 1
  }
  return -1
}

// Two checkpoints of one server for one frontier that differ: no evidence by themselves; a
// client reports only one its own verification refutes.
export const conflicting = (a: Checkpoint, b: Checkpoint) =>
  a.srv === b.srv &&
  JSON.stringify(a.frontier) === JSON.stringify(b.frontier) &&
  (a.recs !== b.recs || a.sum !== b.sum || a.count !== b.count)
