import { decideContent, pastOf, type AclReplica } from './acl/admit'
import { deviceCertOk, genesisSrv } from './acl/binding'
import {
  bsearch,
  checkTransfer,
  formOf,
  recsDigest,
  frontBits,
  frontDigest,
  frontForm,
  rankIn,
  restoredAt,
  sameEntry,
  sumDigest,
  type CpForm,
  type CpPacked,
  type CpRecord,
  type CpRefusal,
  type FrontBits,
  type Transfer,
} from './acl/checkpoint'
import type { EvalResult } from './acl/facts'
import type { Ix } from './acl/reach'
import { aclContentOk, knownRules, type AclEv, type Cls, type Rank, type Rec } from './acl/rules'
import { canonicalSummary, type Summary } from './acl/summary'
import type { ContentEv } from './acl/visibility'
import {
  aclEvOf,
  claimedId2,
  unsigned2,
  validate2,
  type Checked2,
  type CheckedWire2,
} from './event_v2'
import type { AclRoom, Fresh } from './acl_room'

// Checkpoints in the room: the signer's pass, adoption, and the joiner's background
// verification. While verifying, the room shows the adopted state and decides arrivals against it;
// those verdicts are provisional: never stored as final or used to refuse a later event, and each
// is decided again when verification ends.

// `mismatch`: a wire the signer vouched for fails its checks, or its records or states differ
// from ours (evidence against its device: it signed them all, of our evaluator version).
export type Verify =
  'verifying' | 'verified' | { mismatch: { signer: string; dev: string; first: string } }

// The end of a verification: the records to store for every admitted ACL event, and the events
// (arrivals while verifying, or the transfer's on a mismatch) the verified state doesn't keep.
export interface Verified {
  state: Verify
  fresh: Fresh[]
  refused: string[]
}

export interface Signed {
  form: CpForm
  sum: string
}

// The adopted positions: the index of each, and the frontier state over the joiner's index, once
// every event is restored.
class Adoption {
  private idx?: Int32Array
  private fb?: FrontBits
  constructor(
    private ix: Ix,
    readonly t: Pick<Transfer, 'ids' | 'front'>
  ) {}
  private ready() {
    if (!this.idx) {
      const n = this.t.ids.length
      if (this.ix.n < n) throw new Error('checkpoint state read before its events are restored')
      const idx = new Int32Array(n)
      for (let p = 0; p < n; p++) idx[p] = this.ix.at.get(this.t.ids[p])!
      this.idx = idx
      this.fb = frontBits(this.t.front, this.t.ids, idx)
    }
    return { idx: this.idx, fb: this.fb! }
  }
  stateOf(id: string, p: CpPacked): EvalResult {
    const { idx, fb } = this.ready()
    return restoredAt(this.ix, this.ix.at.get(id)!, p, fb, this.t.ids, idx)
  }
}

// An adopted admission record, its St(e) restored from the packed form when first read.
class AdoptedRec implements Rec {
  k: Rank
  cls: Cls
  self: boolean
  exempt: boolean
  depth: number
  epoch: string
  pool?: string[]
  private st?: EvalResult
  constructor(
    private ad: Adoption,
    private id: string,
    r: CpRecord,
    private p: CpPacked
  ) {
    this.k = rankIn(r.k)
    this.cls = r.cls
    this.self = r.self
    this.exempt = r.exempt
    this.depth = r.depth
    this.epoch = r.epoch
    if (r.pool) this.pool = r.pool
  }
  get local(): EvalResult {
    return (this.st ??= this.ad.stateOf(this.id, this.p))
  }
}

// A verification under way.
export class CpRun {
  at = 0
  // ACL events admitted while verifying (decided again after the transfer), and content stored.
  provA: { id: string; w: CheckedWire2 }[] = []
  provC = new Set<string>()
  state: Verify = 'verifying'
  // Each event's wire checks, when made for the whole transfer at once (acl_room.ts preverify).
  checked: Checked2[] | null = null
  constructor(
    readonly t: Transfer,
    readonly rules: number,
    // Each event's wire signature, as the transfer carries it.
    readonly sigs: ReadonlyMap<string, string>,
    readonly ver: AclRoom
  ) {}
}

// The signer's pass: null when the replica can't sign one (headers held, unknown rules, nothing
// held, a wire's signature not given).
export function signerPass(
  r: AclReplica,
  summary: () => Summary,
  sigs: Readonly<Record<string, string>>
): Signed | null {
  const ix = r.acl.ix
  if (r.unknownRules !== undefined || r.acl.headerIds().size || !ix.n) return null
  for (let i = 0; i < ix.n; i++) if (typeof sigs[ix.ids[i]] !== 'string') return null
  const form = formOf(
    r.acl,
    id => r.rec(id),
    id => sigs[id]
  )
  return { form, sum: sumDigest(canonicalSummary(summary())) }
}

// Restores the transfer's events and records into an empty replica, then checks the restored
// state against the frontier state carried and the signing device's liveness. Adopted: the rules
// version and each event's signature.
export function adopt(
  r: AclReplica,
  srv: string,
  x: Transfer,
  impl: number
): CpRefusal | { rules: number; sigs: Map<string, string> } {
  if (r.order.length || r.unknownRules !== undefined || !x.events.length) return 'shape'
  const g = unsigned2(x.events[0], null)
  if (!g.ok || g.id !== srv || g.wire.ev.t !== 'genesis') return 'srv'
  const genesis = aclEvOf(g.id, g.wire)
  const rules = genesis.c.rules
  if (!knownRules(rules)) return 'shape'
  const why = checkTransfer(x, genesis.c.owners ?? [], srv, impl, rules)
  if (why) return why
  const evs: AclEv[] = [genesis]
  const sigs = new Map([[g.id, g.wire.sig]])
  for (let i = 1; i < x.events.length; i++) {
    const v = unsigned2(x.events[i], srv, rules as number)
    if (!v.ok) return 'records'
    evs.push(aclEvOf(v.id, v.wire))
    sigs.set(v.id, v.wire.sig)
  }
  const bySig = x.ids.map(id => sigs.get(id) ?? '')
  if (recsDigest(x.ids, bySig, x.recs, x.packed) !== x.cp.recs) return 'records'
  if (!boundDevice(evs, srv, x.cp.signer, x.cp.dev)) return 'device'
  if (!restoreForm(r, evs, x)) return 'records'
  const st = r.state()
  if (frontDigest(frontForm(r.acl, positionsOf(r.acl.ix, x.ids)).front) !== x.cp.front)
    return 'front'
  const devs = st.facts.devs.get(x.cp.signer)
  if (!devs?.has(x.cp.dev) || st.facts.revoked.has(x.cp.dev)) return 'device'
  return { rules: rules as number, sigs }
}

// The signing device's binding to the owner, proven by the owner's identity key itself (the
// transfer's records can't vouch for it): the genesis bundle naming it, or a device_add the
// identity key certified.
function boundDevice(evs: readonly AclEv[], srv: string, signer: string, dev: string) {
  const g = evs[0]
  let gsrv: string
  try {
    gsrv = genesisSrv(g.c)
  } catch {
    return false
  }
  if (
    (g.c.owners ?? []).some(
      o => o.ik === signer && o.dk === dev && deviceCertOk(signer, gsrv, signer, dev, '', o.dcert)
    )
  )
    return true
  return evs.some(
    e =>
      e.t === 'device_add' &&
      e.a === signer &&
      e.dev === dev &&
      deviceCertOk(signer, srv, signer, dev, e.iprev ?? '', e.c.dcert)
  )
}

// The events, in an order they can be admitted in, each restored with its record and packed
// state (no event decided): false unless they are exactly the form's ids, each after its parents.
export function restoreForm(
  r: AclReplica,
  evs: readonly AclEv[],
  f: Pick<Transfer, 'ids' | 'recs' | 'packed' | 'front'>
): boolean {
  if (evs.length !== f.ids.length) return false
  const ad = new Adoption(r.acl.ix, f)
  const seen = new Uint8Array(f.ids.length)
  for (const [i, e] of evs.entries()) {
    const p = bsearch(f.ids, e.id)
    if (p < 0 || seen[p]) return false
    seen[p] = 1
    if ((i > 0 || e.t !== 'genesis') && (!e.ap.length || !e.ap.every(q => r.indexed(q))))
      return false
    if (!aclContentOk(e.t, e.c, r.rules)) return false
    r.restore(e, new AdoptedRec(ad, e.id, f.recs[p], f.packed[p]))
  }
  return true
}

// Positions by index of `ids` (sorted) over the index holding them.
const positionsOf = (ix: Ix, ids: readonly string[]) => {
  const pos = new Int32Array(ix.n)
  for (let p = 0; p < ids.length; p++) pos[ix.at.get(ids[p])!] = p
  return pos
}

// The first position whose record or packed state differs.
const firstDiff = (t: Transfer, f: CpForm) => {
  for (let p = 0; p < t.ids.length; p++)
    if (f.ids[p] !== t.ids[p] || !sameEntry(f.recs[p], f.packed[p], t.recs[p], t.packed[p]))
      return t.ids[p]
  return ''
}

// Admits up to `budget` more of the transfer's events in the verifying replica, each checked whole
// (signature included). Null while more remain; at the end, what verification decided.
export function verifyStep(run: CpRun, budget: number): Verify | null {
  const { t, ver, rules } = run
  const srv = t.cp.srv
  const end = Math.min(t.events.length, run.at + budget)
  const lie = (first: string): Verify => ({
    mismatch: { signer: t.cp.signer, dev: t.cp.dev, first },
  })
  for (; run.at < end; run.at++) {
    const v = run.checked?.[run.at] ?? validate2(t.events[run.at], run.at === 0 ? null : srv, rules)
    if (!v.ok) return lie(claimedId2(t.events[run.at]) ?? '')
    const out = ver.receiveAcl(v.id, v.wire, Infinity)
    if (out.s !== 'A') return lie(v.id)
  }
  if (run.at < t.events.length) return null
  const form = formOf(
    ver.r.acl,
    id => ver.r.rec(id),
    id => run.sigs.get(id) ?? ''
  )
  const sum = sumDigest(canonicalSummary(ver.freshSummary()))
  if (form.digests.recs === t.cp.recs && form.digests.front === t.cp.front && sum === t.cp.sum)
    return 'verified'
  return lie(firstDiff(t, form))
}

// After verification: the verifying replica decides again what arrived meanwhile, then replaces
// the adopted one; content stored while verifying is decided again against it.
export function settle(run: CpRun, contents: ReadonlyMap<string, ContentEv>, now: number) {
  const { ver } = run
  const refused: string[] = []
  if (typeof run.state === 'object') refused.push(...run.t.ids.filter(id => !ver.r.admitted(id)))
  for (const { id, w } of run.provA) {
    const out = ver.receiveAcl(id, w, now)
    if (out.s !== 'A') refused.push(id)
  }
  const r: AclReplica = ver.r
  const ix = r.acl.ix
  const gone: string[] = []
  for (const id of run.provC) {
    const m = contents.get(id)
    if (!m) continue
    const ok =
      m.ap.every(p => r.indexed(p)) &&
      decideContent(m, pastOf(ix, m.ap), r.acl.contentStateOf(m.ap)).ok
    if (!ok) gone.push(id)
  }
  return { r, refused: [...refused, ...gone], gone }
}
