import { IMPL } from './acl/constants.gen'
import { postTimer, isTimer } from '../message_timer'
import { copyReceipt } from './disappear'
import { FORUMS_ENABLED } from '../forum/rules'
import { forumFields, type ResolvedPost, type VoteCount } from './forum_ops'
import { postMark, type RoomHook } from './hooks'
import type { FollowStamp } from './follow_records'
import { copyClaim, editClaim } from './follow_proof'
import { signedRoles, type GroupRights } from './group_mentions'
import { previewChoice } from './preview_visibility'
import {
  aclRemaining,
  AclReplica,
  decide,
  decideContent,
  identityHead,
  pastOf,
  type AdmitOpts,
  type Verdict,
} from './acl/admit'
import {
  applyDelta,
  diffPacked,
  emptyPacked,
  packedResult,
  samePacked,
  type StDelta,
} from './acl/packed'
import { partsOf } from '../features/parts'
import type { ResetFact } from '../profile_reset'
import type { EvalResult, RSet } from './acl/facts'
import type { Drop } from './acl/storage'
import {
  canView,
  idOp,
  introduces,
  mayPin,
  outranksIn,
  poster,
  rkey,
  knownRules,
  readsHistory,
  rulesOf,
  RULES_HISTORY,
  aclContentOk,
  type AclContent,
  type AclEv,
  type AdminFact,
  type Cls,
  type Rank,
  type Rec,
} from './acl/rules'
import {
  BIG,
  diffSummary,
  emptySummary,
  type OverSum,
  type CategorySum,
  type ChcatSum,
  type SeparatorSum,
  type RoleSum,
  type SumDelta,
  type Summary,
} from './acl/summary'
import { buildSummary, inviteOf, type SumMemo, type SummarySource } from './acl/summary_oracle'
import { ContentView, type ContentEv, type Hidden } from './acl/visibility'
import type { RoomCtx } from './acl_room_ctx'
import {
  aclEvOf,
  claimedId2,
  contentEvOf,
  validate2,
  validateMany,
  type CheckedWire2,
  type WireV2,
} from './event_v2'
import type { SigJob } from './keys'
import type { Proven } from './proven'
import { refusedFor, type Refused } from './refused'
import { AGREED } from './limits'
import { digestOf, parseStoredEval, type StoredEval } from './eval_store'
import { parseTransfer, type CpRefusal } from './acl/checkpoint'
import {
  adopt,
  CpRun,
  settle,
  signerPass,
  verifyStep,
  type Signed,
  type Verified,
  type Verify,
} from './acl_room_checkpoint'
import * as flows from './acl_room_flows'
import * as storage from './acl_room_storage'
import { purgeFields } from './purge'

// One P2P server's evaluator state, where the host runs it (a worker in the browser): the ACL
// replica, the content it holds, and what the page mirrors of the current state. The page stores
// events; this decides them, plans honest events, answers visibility
// and history questions, and sends the current state as deltas.

export const MAX_PARENTS = AGREED.ap

// The version of the evaluator and of the records it stores: a record or cache of
// another version is not read; its events are admitted again. A header's record (its event can't
// be admitted again) is read from these versions too: its admission fields never changed.
export { IMPL }
const HEADER_IMPLS: readonly number[] = [2, 3, 4]

// The persisted admission record of an ACL event: its Rec without St(e), and St(e) as a delta
// against the recorded state of one of its parents (`b`), so a cold start admits nothing again.
export interface PackedRec {
  v: number
  k: Rank
  cls: Cls
  self: boolean
  exempt: boolean
  depth: number
  epoch: string
  pool?: PoolDelta
  st: PackedSt
}

// St(e) against its base's state: the statuses (StDelta), and the fork points, contested
// rotations and pool candidates as entries set and keys removed, ids added and removed.
export interface PackedSt extends StDelta {
  b?: string
  F?: [string, number][]
  Fx?: string[]
  FI?: [string, number][]
  FIx?: string[]
  RF?: [string[], string[]]
  PC?: [string[], string[]]
}

// U(e) against the pool of the latest parent posted by the same identity (`b`).
export interface PoolDelta {
  b?: string
  add?: string[]
  del?: string[]
}

export interface AclItem {
  id: string
  w: WireV2
  rec?: PackedRec
  // A dropped event's header: restored from its record, never admitted again.
  hdr?: true
}

// `prov`: decided against a checkpoint's adopted state while verifying it (acl_room_checkpoint.ts):
// the record isn't stored and the refusal isn't final; verification decides it again.
export type Received =
  | { s: 'A'; rec: PackedRec; aseq: number; prov?: true }
  | { s: 'C'; timer?: number; copyReceipt?: string }
  | { s: 'H' }
  | { s: 'R'; why: string; prov?: true }
  | { s: 'M'; why: string }
  | { s: 'U'; rules: number }
  | { s: 'P'; missing: string[] }

type Stored = 'A' | 'C' | 'U'

// A verdict the store takes an event with: admitted, counted content, or an event of rules this
// build doesn't know. Only the room's own judgement gives one.
export type Admitted = Proven<Extract<Received, { s: Stored }>, 'admitted'>

// What the room answers about an event.
export type Judged = Admitted | Exclude<Received, { s: Stored }>

// What a message shows: hidden or not, its last edit, its reactions and its pin, and whether its
// mention of everyone counts.
export interface Shown {
  forum?: { post?: ResolvedPost; votes: VoteCount }
  pollEffects?: string[]
  // The webhook the message posts as.
  hook?: RoomHook
  // The guest the message posts for, through a bridge the room is published on.
  guest?: string
  follow?: import('./follow_projection').FollowLabel
  followStatus?: { id: string; version: string; state: import('../channel_follows').DeliveryState }
  groups?: GroupRights
  hidden: Hidden | null
  edit: string | null
  removedCards?: string[]
  cardEdit?: string
  altEdit?: string
  previewChoice?: { id: string; hidden: boolean }
  reactions: { id: string; a: string; key: string }[]
  pin: { id: string; on: boolean } | null
  publication?: import('./announcements').Publication
  everyone: boolean
  // A pin: its author held Manage messages where it was posted (it counts).
  pins?: boolean
  roomEvent?: boolean
  // A `store` write that counts (acl/facts.ts storeOf).
  store?: boolean
}

export interface PlanReq {
  t: string
  L: 'a' | 'c'
  a: string
  dev: string
  // kick, ban, revoke: the member the watermark covers
  to?: string
  // A position to sign at instead of the heads (a revocation positioned at the last trusted
  // point); this device's last ACL event is kept in its closure.
  ap?: string[]
}

export interface Plan {
  remaining?: number
  ap: string[]
  iprev?: string
  seen?: Record<string, number>
  ts: number
  // The device's last ACL event in the replica and its seq, and its highest seq (ACL and content).
  aprev?: string
  aclSeq: number
  seq: number
}

// An event the evaluator admitted again on a cold start (stored without a record it can read).
export interface Fresh {
  id: string
  aseq: number
  rec: PackedRec
}

// The fields of a content event that admission and visibility read; the rest stays in storage.
export const trimContent = (m: ContentEv): ContentEv => {
  const c = m.c
  if (!c) return m
  const t: Record<string, unknown> = {}
  if (FORUMS_ENABLED && !m.forum && typeof c.ch === 'string') {
    const fields = forumFields(m.t, c)
    if (fields) m = { ...m, forum: fields }
  }
  if (m.t === 'fcopy' || m.t === 'fedit' || m.t === 'fgone' || m.t === 'fstate') {
    for (const key of ['f', 'src', 'why', 's', 'mark'])
      if (typeof c[key] === 'string') t[key] = c[key]
    if (m.t === 'fcopy' && !m.copy) m = { ...m, copy: copyClaim(c) }
    if (m.t === 'fedit' && !m.followEdit) m = { ...m, followEdit: editClaim(c) }
  }
  if (m.t === 'msg' && (typeof c.thread === 'string' || c.thread === true)) t.thread = c.thread
  if (m.t === 'purge') Object.assign(t, purgeFields(c))
  if (m.t === 'publish' && typeof c.after === 'string') t.after = c.after
  for (const k of ['target', 'ch', 'key', 'on', 'everyone']) if (c[k] !== undefined) t[k] = c[k]
  if (m.t === 'msg') {
    const post = postMark(c)
    if (post) Object.assign(t, post)
    if (c.poll !== undefined) t.poll = true
    if (c.here === true) t.here = true
    // The guest a bridge posts for; a value that is no guest id is kept only as present.
    if (c.g !== undefined) t.g = typeof c.g === 'string' && c.g.length <= 16 ? c.g : true
    const ids = signedRoles(c.roles)
    if (ids.length) t.roles = ids
  }
  // Presence bits locate the latest edit with cards or descriptions. Their contents stay in storage.
  if (m.t === 'edit' && Object.hasOwn(c, 'emb')) t.emb = true
  if (m.t === 'edit' && Object.hasOwn(c, 'alts')) t.alts = true
  const visibility = m.t === 'edit' || m.t === 'unembed' ? previewChoice(m.id, m.ts, c) : null
  if (visibility) {
    t.noemb = visibility.hidden
    if (visibility.after) t.noemb_after = visibility.after
  }
  const parts = m.parts ?? partsOf(m.t, c)
  return parts.length ? { ...m, c: t, parts } : { ...m, c: t }
}

// A follow edit points to a signed original in a different room. It inherits
// the deadline of its local delivery, regardless of their order of arrival.
function receiptOf(m: ContentEv) {
  const original = m.copy?.original ?? m.followEdit?.original
  return original && typeof m.c?.f === 'string' ? copyReceipt(m.c.f, original) : undefined
}

const isStrs = (x: unknown) => Array.isArray(x) && x.every(v => typeof v === 'string')
const isDelta = (x: unknown) =>
  x === undefined || (Array.isArray(x) && x.length === 2 && isStrs(x[0]) && isStrs(x[1]))
const isRank = (x: unknown) =>
  Array.isArray(x) && x.length === 2 && typeof x[0] === 'number' && typeof x[1] === 'string'
const isPairs = (x: unknown, v: (y: unknown) => boolean) =>
  x === undefined ||
  (Array.isArray(x) &&
    x.every(p => Array.isArray(p) && p.length === 2 && typeof p[0] === 'string' && v(p[1])))

// A record this build reads: its version and the types of every field (one from an import or an
// older build is admitted again instead).
export const recOk = (x: unknown, versions: readonly number[] = [IMPL]): x is PackedRec => {
  if (typeof x !== 'object' || x === null) return false
  const r = x as Record<string, unknown>
  const st = r.st as Record<string, unknown> | undefined
  return (
    versions.includes(r.v as number) &&
    isRank(r.k) &&
    ['G', 'D', 'R', 'A'].includes(r.cls as string) &&
    typeof r.self === 'boolean' &&
    typeof r.exempt === 'boolean' &&
    Number.isSafeInteger(r.depth) &&
    typeof r.epoch === 'string' &&
    (r.pool === undefined ||
      (typeof r.pool === 'object' &&
        r.pool !== null &&
        ((r.pool as PoolDelta).b === undefined || typeof (r.pool as PoolDelta).b === 'string') &&
        ((r.pool as PoolDelta).add === undefined || isStrs((r.pool as PoolDelta).add)) &&
        ((r.pool as PoolDelta).del === undefined || isStrs((r.pool as PoolDelta).del)))) &&
    typeof st === 'object' &&
    st !== null &&
    (st.b === undefined || typeof st.b === 'string') &&
    ['X', 'T', 'E', 'V'].every(k => isDelta(st[k])) &&
    isPairs(st.C, isRank) &&
    (st.Cd === undefined || isStrs(st.Cd)) &&
    isPairs(st.F, v => typeof v === 'number') &&
    isPairs(st.FI, v => typeof v === 'number') &&
    (st.Fx === undefined || isStrs(st.Fx)) &&
    (st.FIx === undefined || isStrs(st.FIx)) &&
    isDelta(st.RF) &&
    isDelta(st.PC)
  )
}

// A record's references are to the event's own parents (restored before it), so a record can't
// name an event that isn't there, or make a cycle.
export const refsOk = (ap: readonly string[], r: PackedRec) =>
  (r.st.b === undefined || ap.includes(r.st.b)) &&
  (r.pool?.b === undefined || ap.includes(r.pool.b))

// A record keeps the infinite ranks of owners and non-members as +-2^53 (as toStored does).
const rankOut = (r: Rank): Rank => [
  r[0] === Infinity ? BIG : r[0] === -Infinity ? -BIG : r[0],
  r[1],
]
const rankIn = (r: Rank): Rank => [r[0] === BIG ? Infinity : r[0] === -BIG ? -Infinity : r[0], r[1]]

const mapDelta = (cur: ReadonlyMap<string, number>, base: ReadonlyMap<string, number>) => {
  const set: [string, number][] = []
  for (const [k, v] of cur) if (base.get(k) !== v) set.push([k, v])
  const del = [...base.keys()].filter(k => !cur.has(k))
  return { set, del }
}
const mapApply = (
  base: ReadonlyMap<string, number>,
  set: [string, number][] = [],
  del: string[] = []
): ReadonlyMap<string, number> => {
  if (!set.length && !del.length) return base
  const m = new Map(base)
  for (const k of del) m.delete(k)
  for (const [k, v] of set) m.set(k, v)
  return m
}
const setDelta = (cur: RSet<string>, base: RSet<string>) => {
  const add = [...cur].filter(x => !base.has(x))
  const del = [...base].filter(x => !cur.has(x))
  return add.length || del.length ? ([add, del] as [string[], string[]]) : undefined
}
const setApply = (base: RSet<string>, d?: [string[], string[]]): RSet<string> => {
  if (!d) return base
  const s = new Set(base)
  for (const x of d[1]) s.delete(x)
  for (const x of d[0]) s.add(x)
  return s
}

// What a cold start found to drop: stored events that are not admitted (an import), with the ids
// of content that failed its decision.
export type WireCheck = { ok: true; id: string; wire: CheckedWire2 } | Refused

export interface Restored {
  // Timers derived from signed parents for imported or older records.
  timers?: [string, number][]
  receipts?: [string, string][]
  fresh: Fresh[]
  refused: string[]
  // A recorded state that didn't match its evaluation: every event was admitted again.
  mismatch: boolean
  // Headers whose record can't be read: they can't be admitted again (their content is gone).
  lost: string[]
}

// What storage drops: ACL events (their headers kept as `acl/` decides), and
// content with its header (only the id stays).
export interface Drops {
  acl: Drop[]
  content: string[]
}

// Evidence a proof can carry now: the pair against `dev` with the lowest fork
// point, which a proof posted from the asking device would have admitted.
export interface ProofCand {
  dev: string
  f: number
  x: string
  y: string
}

// A cause hiding held content that still has its body, with S2 and S3; S1 holds (it
// hides that content now). `self`: a counted redaction by the content's own author.
export interface Cause {
  id: string
  kind: 'deny' | 'wipe' | 'redact' | 'self'
  stable: boolean
  ids: string[]
}

export interface Reapply {
  id: string
  t: string
  c: AclContent
  // From an old copy: the role it names (not @everyone) as the upgrade carried
  // it over, to find the role the carry-over made from it in the new copy.
  roleWas?: RoleSum
}

export interface Disowned {
  seq: number
  // `ends`: a timeout that ends one.
  acts: { id: string; t: string; ts: number; to?: string; ends?: true }[]
  content: number
  lose: string[]
  ap: string[] | null
  live: boolean
  devs: string[]
  seen: Record<string, number>
}

// What an upgrade carries over, the old copy's state at the upgrade's parents.
export interface Carried {
  members: string[]
  bans: string[]
  holds: Record<string, string[]>
  roles: Record<string, RoleSum>
  channels: Record<string, AclContent>
  overwrites?: Record<string, Record<string, OverSum>>
  categories?: Record<string, CategorySum>
  chcats?: Record<string, ChcatSum>
  separators?: Record<string, SeparatorSum>
  settings: AclContent | null
  memberList?: AclContent | null
  colors?: AclContent | null
  channelFeatures?: Record<string, AclContent>
  intake?: Record<string, AclContent>
  annc?: Record<string, AclContent>
  followWrites?: Record<string, FollowStamp>
  fol?: Record<string, AclContent>
  fwr?: Record<string, AclContent>
  hooks?: Record<string, AclContent>
  hooksOut?: Record<string, AclContent>
  frames?: Record<string, AclContent>
  guestMods?: Record<string, AclContent>
  features?: AclContent | null
  joinMode?: AclContent | null
  joins?: AclContent | null
  files?: AclContent | null
  autoState?: AclContent | null
  visitors?: AclContent | null
  // The `profile_mode`, `about` and `store` registers as written, the resets of members' room
  // profiles that count, and when each member's timeout in force ends (ms).
  profileMode?: AclContent | null
  about?: AclContent | null
  store?: AclContent | null
  resets?: Record<string, ResetFact>
  timeouts?: Record<string, number>
  // Each admin's mask.
  admins?: Record<string, AdminFact>
}

export interface Purgeable {
  // Every removal and wiping ban in effect, for the page's clock (S4).
  live: string[]
  causes: Cause[]
  // Hidden bodies with no such cause (cut): evicted only under pressure.
  other: string[]
}

// A stored admission record, its St(e) built when first read.
class StoredRec implements Rec {
  k: Rank
  cls: Cls
  self: boolean
  exempt: boolean
  depth: number
  epoch: string
  pool?: string[]
  private st?: EvalResult
  constructor(
    private room: AclRoom,
    private e: AclEv,
    p: PackedRec,
    private header: boolean
  ) {
    this.k = rankIn(p.k)
    this.cls = p.cls
    this.self = p.self
    this.exempt = p.exempt
    this.depth = p.depth
    this.epoch = p.epoch
    const pool = room.poolOfStored(p)
    if (pool) this.pool = pool
  }
  get local(): EvalResult {
    return (this.st ??= this.room.stateOfStored(this.e, this.header))
  }
}

// The room as its storage policy and flows modules see it (acl_room_ctx.ts).
const ctx = (r: AclRoom) => r as unknown as RoomCtx

export class AclRoom {
  r: AclReplica
  private contents = new Map<string, ContentEv>()
  private maxContent = new Map<string, number>()
  private cv: ContentView | null = null
  private cvAt = -1
  private evals = 0
  private sent: Summary = emptySummary()
  // Deltas of stored records not rebuilt yet (rebuilt when first read, then dropped).
  private packed = new Map<string, PackedSt>()
  private rejected = new Set<string>()
  private unknownCount = 0
  // Storage: ACL events dropped from it that the index still holds whole (whether each kept its
  // header; after a cold start headers are outside the index), content held without its body,
  // devices with new events since proofs were last looked for, and S2/S3 of causes in the current
  // state.
  private gone = new Map<string, boolean>()
  // Indexed from their headers (content cites them): their whole events replace them on arrival.
  private trimmed = new Set<string>()
  private bodiless = new Set<string>()
  private evicted = new Set<string>()
  // Evicted edits by their target: they come back with it.
  private evictedEdits = new Map<string, Set<string>>()
  private dirty = new Set<string>()
  private stab = new Map<string, boolean>()
  private stabAt = -1

  constructor(
    readonly srv: string,
    private opts: Partial<AdmitOpts> = {}
  ) {
    this.r = new AclReplica(opts)
  }

  // ----- Cold start -----

  // Rebuilds the replica from stored events in admission order. An event stored with a record this
  // build reads is indexed as it was admitted (its St(e) rebuilt, sharing its base's chunks, only
  // when read); one without (an import, another version) is admitted again. Then a few recorded
  // states are checked against their evaluation (the newest, and a sample): a mismatch admits
  // every event again. `check`: content to decide (an import), not only to hold.
  restore(
    items: readonly AclItem[],
    contents: readonly ContentEv[],
    check: readonly { id: string; w: CheckedWire2 }[] = [],
    bodiless: readonly string[] = [],
    evicted: readonly string[] = [],
    ev?: unknown
  ): Restored & { adopted: boolean } {
    const evs = items.map(it => ({ e: aclEvOf(it.id, it.w), rec: it.rec, hdr: it.hdr }))
    const out = this.restoreEvs(evs)
    for (const m of contents) this.indexCited(m.ap)
    const adopted = ev !== undefined && this.adopt(ev, out)
    for (const m of contents) this.noteContent(trimContent(m))
    for (const id of bodiless) this.bodiless.add(id)
    for (const id of evicted) if (this.bodiless.has(id)) this.evict(id, true)
    for (const i of this.r.acl.ix.byDev.keys()) this.dirty.add(i)
    for (const m of contents) this.dirty.add(m.dev)
    for (const c of check) {
      this.contents.delete(c.id)
      this.indexCited(c.w.ev.ap ?? [])
      const v = this.receiveContent(c.id, c.w, Infinity)
      if (v.s !== 'C' && v.s !== 'U') out.refused.push(c.id)
    }
    this.changed()
    if (adopted) this.storedAt = this.evals
    // A server import is untrusted. Even a message with no exp field must get the
    // timer from its signed position. Most runs of messages have identical parents.
    const timed =
      this.r.unknownRules === undefined &&
      evs.some(
        ({ e }) => (e.t === 'channel' || e.t === 'role_meta') && isTimer(e.c.disappear_seconds)
      )
    let previous: readonly string[] = []
    let at: EvalResult | undefined
    for (const m of this.contents.values()) {
      if (m.t === 'fcopy' || m.t === 'fedit') {
        const receipt = receiptOf(m)
        if (receipt) (out.receipts ??= []).push([m.id, receipt])
      }
      if (!timed || (m.t !== 'msg' && m.t !== 'fcopy')) continue
      if (!at || previous.length !== m.ap.length || m.ap.some((p, i) => p !== previous[i])) {
        if (!m.ap.every(p => this.r.indexed(p))) continue
        at = this.r.acl.contentStateOf(m.ap)
        previous = m.ap
      }
      const timer = this.messageTimer(m, at)
      if (timer) (out.timers ??= []).push([m.id, timer])
    }
    return { ...out, adopted }
  }

  // A stored evaluation of exactly the events restored, taken as the current state: only when
  // every record was trusted (no event decided again, the sample check passed) and it is of this
  // evaluator, room, size and event set.
  private adopt(x: unknown, out: Restored): boolean {
    if (out.mismatch || out.fresh.length || this.r.unknownRules !== undefined) return false
    const acl = this.r.acl
    const s = parseStoredEval(x, this.srv, IMPL, acl.ix.n)
    if (!s || s.digest !== this.digest()) return false
    acl.adopt(s.ev)
    return true
  }
  private digest() {
    return digestOf(this.r.acl.ix.ids, this.r.acl.headerIds())
  }
  // The current evaluation to store, when it changed since the one stored last.
  private storedAt = -1
  evalOut(): StoredEval | null {
    if (this.r.unknownRules !== undefined || this.storedAt === this.evals || this.cpRun) return null
    this.storedAt = this.evals
    const acl = this.r.acl
    return { room: this.srv, impl: IMPL, digest: this.digest(), n: acl.ix.n, ev: acl.saved() }
  }

  // Content citing a header (hidden content storage keeps, or an import) needs it indexed for its
  // position: from its header, with the headers among its parents; they stay dropped in storage.
  private indexCited(ap: readonly string[]) {
    for (const p of ap)
      if (this.r.acl.isHeader(p)) {
        const up = [p]
        while (up.length) {
          const h = up.pop()!
          if (this.gone.has(h)) continue
          this.gone.set(h, true)
          this.trimmed.add(h)
          for (const q of this.r.ev(h).ap) if (this.r.acl.isHeader(q)) up.push(q)
        }
        this.r.indexHeader(p)
      }
  }

  // The ACL part of a cold start, from events and their stored records.
  restoreEvs(items: readonly { e: AclEv; rec?: PackedRec; hdr?: true }[]): Restored {
    let out = this.restoreAcl(items, true)
    if (this.verify(items)) return { ...out, mismatch: false }
    this.reset()
    out = this.restoreAcl(items, false)
    return { ...out, mismatch: true }
  }

  private reset() {
    this.r = new AclReplica(this.opts)
    this.packed.clear()
    this.built.clear()
    this.restoredIds.clear()
    this.rejected.clear()
    this.unknownCount = 0
    this.cv = null
    this.gone.clear()
    this.trimmed.clear()
  }

  private restoreAcl(
    items: readonly { e: AclEv; rec?: PackedRec; hdr?: true }[],
    records: boolean
  ) {
    const fresh: Fresh[] = []
    const refused: string[] = []
    const lost: string[] = []
    for (const it of items) {
      const e = it.e
      // A header is restored from its record whatever else is trusted: nothing can decide it again.
      if (it.hdr) {
        if (
          this.r.unknownRules === undefined &&
          recOk(it.rec, HEADER_IMPLS) &&
          refsOk(e.ap, it.rec) &&
          e.ap.every(p => this.r.admitted(p))
        )
          this.r.restoreHeader(e, this.headerRec(e, it.rec))
        else lost.push(e.id)
        continue
      }
      if (this.r.unknownRules !== undefined || (e.t === 'genesis' && !knownRules(e.c.rules))) {
        this.r.restoreUnknown(e, this.r.unknownRules ?? (e.c.rules as number))
        this.r.forget(e.id)
        this.unknownCount++
        continue
      }
      if (e.t === 'channel' && !aclContentOk(e.t, e.c, this.r.rules)) {
        refused.push(e.id)
        continue
      }
      if (records && recOk(it.rec) && refsOk(e.ap, it.rec) && e.ap.every(p => this.r.indexed(p))) {
        this.r.restore(e, this.lazyRec(e, it.rec))
        continue
      }
      const before = this.r.order.length
      const v = this.r.receive(e)
      if (v.s !== 'A' && v.s !== 'P') refused.push(e.id)
      for (const id of this.r.order.slice(before))
        fresh.push({
          id,
          aseq: this.r.acl.ix.at.get(id)!,
          rec: this.pack(this.r.ev(id), this.r.rec(id)),
        })
    }
    // Still pending after every stored event: never admitted here.
    for (const it of items) if (this.r.status.get(it.e.id)?.s === 'P') refused.push(it.e.id)
    return { fresh, refused, lost }
  }

  // The newest restored records and a sample of the others, against one evaluation each.
  private verify(items: readonly { e: AclEv }[]) {
    const ids = items.map(it => it.e.id).filter(id => this.r.recs.has(id))
    const restored = ids.filter(id => this.restoredIds.has(id))
    if (!restored.length) return true
    const pick = new Set(restored.slice(-2))
    const same = (a: Rec, b: Rec) =>
      rkey(a.k) === rkey(b.k) &&
      a.cls === b.cls &&
      a.self === b.self &&
      a.exempt === b.exempt &&
      a.depth === b.depth &&
      a.epoch === b.epoch &&
      (a.pool ?? []).join() === (b.pool ?? []).join()
    let h = 0
    for (const id of restored) h = (h * 31 + id.charCodeAt(0) + id.charCodeAt(5)) >>> 0
    pick.add(restored[h % restored.length])
    const acl = this.r.acl
    for (const id of pick) {
      const e = this.r.ev(id)
      const rec = this.r.rec(id)
      const fresh = acl.freshStateOf(e.ap)
      if (!samePacked(acl.packedOf(rec.local), acl.packedOf(fresh))) return false
      const d = e.t === 'genesis' ? null : decide(e, pastOf(acl.ix, e.ap), fresh, this.r.opts)
      if (d && (!d.ok || !same(d.rec, rec))) return false
    }
    return true
  }

  private restoredIds = new Set<string>()

  private lazyRec(e: AclEv, p: PackedRec): Rec {
    const st: PackedSt = { ...p.st }
    if (st.C) st.C = st.C.map(([id, r]) => [id, rankIn(r)])
    this.packed.set(e.id, st)
    this.restoredIds.add(e.id)
    return new StoredRec(this, e, p, false)
  }
  // St(e) of a restored record, when first read: from its delta, or (a header's) worked out again.
  stateOfStored(e: AclEv, header: boolean): EvalResult {
    if (header) return this.r.acl.stateOf(e.ap)
    const out = this.built.get(e.id) ?? this.rebuild(e.id)
    this.built.delete(e.id)
    return out
  }
  poolOfStored(p: PackedRec): string[] | undefined {
    if (!p.pool) return undefined
    const base = p.pool.b !== undefined ? (this.r.recs.get(p.pool.b)?.pool ?? []) : []
    const del = new Set(p.pool.del ?? [])
    return [...base.filter(x => !del.has(x)), ...(p.pool.add ?? [])].sort()
  }

  // A header's record: its admission fields; St(e) is worked out if it is ever indexed again.
  private headerRec(e: AclEv, p: PackedRec): Rec {
    return new StoredRec(this, e, p, true)
  }

  // States rebuilt as the base of another before their own record was read.
  private built = new Map<string, EvalResult>()

  // St(e) of a stored event from its base's (rebuilding the bases first, oldest first); each delta
  // is dropped once applied.
  private rebuild(id: string): EvalResult {
    const ix = this.r.acl.ix
    const chain: string[] = []
    for (let at: string | undefined = id; at !== undefined && this.packed.has(at);) {
      chain.push(at)
      at = this.packed.get(at)!.b
    }
    let out: EvalResult | undefined
    for (let i = chain.length - 1; i >= 0; i--) {
      const at = chain[i]
      const st = this.packed.get(at)
      if (!st) continue
      this.packed.delete(at)
      const base = st.b !== undefined ? this.r.acl.packedOf(this.r.rec(st.b).local) : emptyPacked()
      const p = applyDelta(ix, this.r.ev(at).ap, base, st, {
        F: mapApply(base.F, st.F, st.Fx),
        FI: mapApply(base.FI, st.FI, st.FIx),
        RF: setApply(base.RF, st.RF),
        PC: setApply(base.PC, st.PC),
      })
      out = packedResult(ix, p)
      if (at !== id) this.built.set(at, out)
    }
    return out!
  }

  // The record to store with a newly admitted event: St(e) as the chunks it changes against the
  // state of its latest-admitted parent.
  private pack(e: AclEv, rec: Rec): PackedRec {
    const acl = this.r.acl
    const ix = acl.ix
    let b: string | undefined
    let bi = -1
    for (const p of e.ap) {
      const i = ix.at.get(p)!
      if (i > bi) {
        bi = i
        b = p
      }
    }
    const cur = acl.packedOf(rec.local)
    const base = b === undefined ? emptyPacked() : acl.packedOf(this.r.rec(b).local)
    const st: PackedSt = diffPacked(ix, cur, base)
    if (st.C) st.C = st.C.map(([id, r]) => [id, rankOut(r)])
    if (b !== undefined) st.b = b
    const F = mapDelta(cur.F, base.F)
    if (F.set.length) st.F = F.set
    if (F.del.length) st.Fx = F.del
    const FI = mapDelta(cur.FI, base.FI)
    if (FI.set.length) st.FI = FI.set
    if (FI.del.length) st.FIx = FI.del
    const RF = setDelta(cur.RF, base.RF)
    if (RF) st.RF = RF
    const PC = setDelta(cur.PC, base.PC)
    if (PC) st.PC = PC
    const out: PackedRec = {
      v: IMPL,
      k: rankOut(rec.k),
      cls: rec.cls,
      self: rec.self,
      exempt: rec.exempt,
      depth: rec.depth,
      epoch: rec.epoch,
      st,
    }
    if (rec.pool) {
      // the pool of the latest parent by the same poster
      let pb: string | undefined
      let pi = -1
      for (const q of e.ap) {
        const i = ix.at.get(q)!
        if (i > pi && poster(ix.ev[i]) === poster(e)) {
          pi = i
          pb = q
        }
      }
      const base = new Set(pb !== undefined ? (this.r.rec(pb).pool ?? []) : [])
      const cur = new Set(rec.pool)
      const pd: PoolDelta = {}
      if (pb !== undefined) pd.b = pb
      const add = rec.pool.filter(x => !base.has(x))
      const del = [...base].filter(x => !cur.has(x))
      if (add.length) pd.add = add
      if (del.length) pd.del = del
      out.pool = pd
    }
    return out
  }

  // ----- Wire checks (off the page) -----

  // The wire checks of events from a peer, in order, as the page makes them (server/receive.ts
  // checkWire): before the genesis only the genesis is judged, and a genesis among them gives
  // the rules the rest are checked under.
  // `checkWires` with the signatures checked at once by `verify`, once the rules are known.
  async checkWiresBy(
    raws: readonly unknown[],
    verify: (jobs: SigJob[]) => Promise<boolean[]>
  ): Promise<WireCheck[]> {
    const rules = this.r.rules
    if (typeof rules !== 'number') return this.checkWires(raws)
    const genesisOf = (raw: unknown) => {
      const ev = typeof raw === 'object' && raw !== null ? (raw as { ev?: unknown }).ev : undefined
      return typeof ev === 'object' && ev !== null && (ev as { t?: unknown }).t === 'genesis'
    }
    const items = raws.map(raw =>
      genesisOf(raw) ? { raw, srv: null } : { raw, srv: this.srv, rules }
    )
    const out = await validateMany(items, verify)
    return out.map((v, i): WireCheck => {
      const id = claimedId2(raws[i])
      if (!v.ok) return refusedFor(v.why, id)
      if (items[i].srv === null && v.id !== this.srv) return { ok: false, later: false, id }
      return { ok: true, id: v.id, wire: v.wire }
    })
  }

  // Checks the signatures of the adopted checkpoint's events at once by `verify`, for the steps of
  // its verification to take.
  async preverify(verify: (jobs: SigJob[]) => Promise<boolean[]>) {
    const run = this.cpRun
    if (!run || run.checked) return
    const srv = run.t.cp.srv
    const checked = await validateMany(
      run.t.events.map((raw, i) => ({ raw, srv: i === 0 ? null : srv, rules: run.rules })),
      verify
    )
    if (this.cpRun === run) run.checked ??= checked
  }

  checkWires(raws: readonly unknown[]): WireCheck[] {
    let rules: unknown = this.r.rules
    return raws.map((raw): WireCheck => {
      const id = claimedId2(raw)
      const ev = typeof raw === 'object' && raw !== null ? (raw as { ev?: unknown }).ev : undefined
      const genesis =
        typeof ev === 'object' && ev !== null && (ev as { t?: unknown }).t === 'genesis'
      if (!genesis && typeof rules !== 'number') return { ok: false, later: true, id }
      const v = genesis ? validate2(raw, null) : validate2(raw, this.srv, rules as number)
      if (!v.ok) return refusedFor(v.why, id)
      if (genesis && v.id !== this.srv) return { ok: false, later: false, id }
      if (genesis && typeof rules !== 'number')
        rules = (v.wire.c as { rules?: unknown } | null)?.rules
      return { ok: true, id: v.id, wire: v.wire }
    })
  }

  // ----- Checkpoints (acl_room_checkpoint.ts) -----

  private cpRun: CpRun | null = null
  private cpEnd: Verify | null = null

  // The signer's pass over the current state (`sigs`: each event's wire signature, which the
  // records digest takes): null when this room can't sign one.
  checkpointForm(sigs: Readonly<Record<string, string>>): Signed | null {
    return this.cpRun ? null : signerPass(this.r, () => this.freshSummary(), sigs)
  }

  // Adopts a checkpoint's transfer into this empty room: its state shows at once, marked
  // verifying, until `verifyStep` has admitted every event again.
  adoptCheckpoint(x: unknown): CpRefusal | null {
    const t = parseTransfer(x)
    if (!t) return 'shape'
    const out = adopt(this.r, this.srv, t, IMPL)
    if (typeof out === 'string') {
      this.reset()
      return out
    }
    this.cpRun = new CpRun(t, out.rules, out.sigs, new AclRoom(this.srv, this.opts))
    this.cpEnd = null
    this.changed()
    return null
  }

  verifyState(): Verify | null {
    return this.cpRun?.state ?? this.cpEnd
  }

  // Whether `next` (an adopted checkpoint) may take this room's place: this holds no content and
  // nothing of the ACL that `next` doesn't hold.
  replaceableBy(next: AclRoom) {
    return !this.contents.size && this.r.order.every(id => next.r.admitted(id))
  }

  // Up to `budget` more events of the adopted checkpoint admitted again; at the end the verified
  // replica replaces the adopted one, with what to store and what it doesn't keep.
  verifyStep(now: number, budget: number): Verified | null {
    const run = this.cpRun
    if (!run) return null
    const v = verifyStep(run, budget)
    if (!v) return null
    run.state = v
    const { r, refused, gone } = settle(run, this.contents, now)
    this.r = r
    this.rejected = run.ver.rejected
    this.unknownCount = run.ver.unknownCount
    this.packed.clear()
    this.built.clear()
    this.restoredIds.clear()
    this.cv = null
    this.sumMemo = undefined
    this.stab.clear()
    this.stabAt = -1
    for (const id of gone) this.contents.delete(id)
    for (const i of r.acl.ix.byDev.keys()) this.dirty.add(i)
    this.cpRun = null
    this.cpEnd = v
    this.changed()
    const ix = r.acl.ix
    const fresh: Fresh[] = []
    for (let i = 0; i < ix.n; i++) {
      const id = ix.ids[i]
      fresh.push({ id, aseq: i, rec: this.pack(ix.ev[i], r.rec(id)) })
    }
    return { state: v, fresh, refused }
  }

  // ----- Receipt (the page checked the wire and that every ACL parent is held) -----

  receiveAcl(id: string, w: CheckedWire2, now: number): Judged {
    return this.aclVerdict(id, w, now) as Judged
  }

  private aclVerdict(id: string, w: CheckedWire2, now: number): Received {
    const e = aclEvOf(id, w)
    // A dropped event fetched again: admitted as it was (a header is indexed again, whole, once
    // no parent is only a header; one indexed from its header gets its content back).
    if (this.r.acl.isHeader(id)) {
      const missing = e.ap.filter(p => this.r.acl.isHeader(p))
      if (missing.length || !this.r.refill(e)) return { s: 'P', missing }
      this.changed()
      return this.out(e, { s: 'A' })
    }
    if (this.gone.has(id) && this.r.admitted(id)) {
      this.gone.delete(id)
      if (this.trimmed.delete(id)) {
        this.r.replace(e)
        this.changed()
      }
      return this.out(e, { s: 'A' })
    }
    this.dirty.add(e.dev)
    const unknown = this.r.unknownRules
    if (e.ts > now + this.r.local.acl.holdMs && unknown === undefined && e.t !== 'genesis') {
      const v = this.r.judge(e)
      if (v.s === 'A') return { s: 'H' }
      const out = this.out(e, v)
      this.bound(e.id, v)
      return out
    }
    const v = this.r.receive(e)
    if (v.s === 'A' || v.s === 'U') this.changed()
    if (v.s === 'A') this.cpRun?.provA.push({ id, w })
    const out = this.out(e, v)
    this.bound(e.id, v)
    return out
  }

  // The evaluator keeps no rejected or unknown-rules event: a rejected id is remembered (at most
  // `acl.keepRejected`, by id only; a rejected parent rejects its child), an unknown-rules event
  // only counted; a pending one the page holds.
  private bound(id: string, v: Verdict) {
    if (v.s === 'R') {
      this.r.forget(id, true)
      this.rejected.delete(id)
      this.rejected.add(id)
      if (this.rejected.size > this.r.local.acl.keepRejected) {
        const old = this.rejected.values().next().value as string
        this.rejected.delete(old)
        this.r.forget(old)
      }
    } else if (v.s === 'U') {
      this.unknownCount++
      this.r.forget(id)
    } else if (v.s === 'P') this.r.forget(id)
  }

  private out(e: AclEv, v: Verdict): Received {
    switch (v.s) {
      case 'A':
        return {
          s: 'A',
          rec: this.pack(e, this.r.rec(e.id)),
          aseq: this.r.acl.ix.at.get(e.id)!,
          ...(this.cpRun ? { prov: true as const } : {}),
        }
      case 'R':
        return { s: 'R', why: v.why, ...(this.cpRun ? { prov: true as const } : {}) }
      case 'M':
        return { s: 'M', why: v.why }
      case 'U':
        return { s: 'U', rules: v.rules }
      case 'P':
        return { s: 'P', missing: v.missing }
    }
  }

  receiveContent(id: string, w: CheckedWire2, now: number): Judged {
    return this.contentVerdict(id, w, now) as Judged
  }

  private contentVerdict(id: string, w: CheckedWire2, now: number): Received {
    const out = this.contentOut(id, w, now)
    if (!this.cpRun) return out
    if (out.s === 'C') this.cpRun.provC.add(id)
    return out.s === 'R' ? { ...out, prov: true } : out
  }

  private messageTimer(m: ContentEv, at: EvalResult) {
    if ((m.t !== 'msg' && m.t !== 'fcopy') || typeof m.c?.ch !== 'string') return 0
    const F = at.facts
    return postTimer(
      F.channels.get(m.c.ch)?.disappear_seconds,
      F.holds.get(m.a) ?? [],
      id => F.roleMeta.get(id)?.disappear_seconds
    )
  }

  private contentOut(id: string, w: CheckedWire2, now: number): Received {
    if (this.r.unknownRules !== undefined) return { s: 'U', rules: this.r.unknownRules }
    const m = contentEvOf(id, w)
    const known = this.contents.has(id)
    const missing = m.ap.filter(p => !this.r.indexed(p))
    if (missing.some(p => this.r.status.get(p)?.s === 'R')) return { s: 'R', why: 'parent' }
    if (missing.length) return { s: 'P', missing }
    const ix = this.r.acl.ix
    const at = this.r.acl.contentStateOf(m.ap)
    const d = decideContent(m, pastOf(ix, m.ap), at)
    if (!d.ok) return { s: 'R', why: d.why }
    if (m.ts > now + this.r.local.acl.holdMs) return { s: 'H' }
    const timer = this.messageTimer(m, at)
    const admitted: Extract<Received, { s: 'C' }> = timer ? { s: 'C', timer } : { s: 'C' }
    const trimmed = trimContent(m)
    const receipt = receiptOf(trimmed)
    if (receipt) admitted.copyReceipt = receipt
    if (known) return admitted
    this.noteContent(trimmed)
    this.cv?.add(this.contents.get(id)!)
    this.dirty.add(m.dev)
    return admitted
  }

  private noteContent(m: ContentEv) {
    this.contents.set(m.id, m)
    this.maxContent.set(m.dev, Math.max(this.maxContent.get(m.dev) ?? -1, m.seq))
  }

  private changed() {
    this.evals++
  }

  private view(): ContentView {
    if (!this.cv) {
      this.cv = new ContentView(this.r.acl, this.contents.values())
      this.cvAt = this.evals
    } else if (this.cvAt !== this.evals) {
      this.cv.rebase()
      this.cvAt = this.evals
    }
    return this.cv
  }

  // ----- The current state, for the page -----

  // The page's summary, kept between calls (summary.ts builds it, reusing what nothing touched).
  private sumMemo?: SumMemo
  private source(): SummarySource {
    const r = this.r
    return {
      ix: r.acl.ix,
      unknownRules: r.unknownRules,
      unknownCount: this.unknownCount,
      gone: this.gone,
      state: () => r.state(),
      evaluation: () => r.acl.evaluation(),
      heads: ok => this.heads(ok),
    }
  }
  summary(): Summary {
    const { summary, memo } = buildSummary(this.source(), this.sumMemo)
    if (memo) this.sumMemo = memo
    return summary
  }
  // The same, worked out from scratch (tests).
  freshSummary(): Summary {
    return buildSummary(this.source()).summary
  }

  // The invite join `j` of `ik` used, and the code it names (summary.ts).
  private inviteOf(ik: string, j: number) {
    return inviteOf(this.r.acl.ix, this.r.acl.evaluation(), ik, j)
  }
  // What changed since the page's copy (all of it the first time).
  delta(): SumDelta | null {
    const cur = this.summary()
    const d = diffSummary(this.sent, cur)
    this.sent = cur
    return d
  }

  // Forgets what the page holds (it reloads): the next delta is the whole state.
  resetSent() {
    this.sent = emptySummary()
  }

  // ----- Honest events -----

  // Maximal admitted ACL events among those `ok` keeps, newest first.
  private heads(ok: (i: number) => boolean): string[] {
    const ix = this.r.acl.ix
    const cov = new Uint32Array((ix.n + 31) >>> 5)
    const out: string[] = []
    for (let i = ix.n - 1; i >= 0; i--) {
      if (!ok(i) || (cov[i >>> 5] >>> (i & 31)) & 1) continue
      out.push(ix.ids[i])
      ix.orAnc(cov, i)
    }
    return out
  }

  // Parents and chain fields for an event of ours: the citable heads (never an event that is a
  // candidate, void by equivocation, past a revocation's watermark, or of a non-member other than
  // its effective leave, except our own device's chain), at most 10, newest first, with our
  // device's last ACL event in their closure; the identity-chain position of an identity op; the remover's watermark of a kick,
  // ban, revoke or leave over every live device of its target.
  plan(q: PlanReq): Plan {
    const ix = this.r.acl.ix
    if (ix.genesis < 0) return { ap: [], ts: 0, aclSeq: -1, seq: -1 }
    const fe = this.r.acl.evaluation()
    const F = this.r.state().facts
    const own = ix.byDev.get(q.dev) ?? []
    let mine = -1
    for (const i of own) if (mine < 0 || ix.ev[i].seq > ix.ev[mine].seq) mine = i
    const citable = (i: number) => {
      if (!fe.inS(i)) return false
      const e = ix.ev[i]
      // our own chain, and an upgrade even in X (it freezes the old server)
      if (e.dev === q.dev || e.t === 'upgrade') return true
      if (fe.X[i] || fe.tail[i] || fe.candidateIn(i, fe.F, fe.FI, fe.RF, fe.PC)) return false
      // A member's own effective leave is the last event of a member, not a non-member's.
      return F.mem.has(e.a) || i === ix.genesis || (e.t === 'leave' && fe.isEffI(i))
    }
    let ap = q.ap
      ? q.ap.filter(id => this.r.admitted(id)).slice(0, MAX_PARENTS)
      : this.heads(citable).slice(0, MAX_PARENTS)
    if (mine >= 0) {
      const { bits } = ix.closure(ap)
      if (!((bits[mine >>> 5] >>> (mine & 31)) & 1)) {
        if (ap.length >= MAX_PARENTS) ap = ap.slice(0, MAX_PARENTS - 1)
        ap.push(ix.ids[mine])
      }
    }
    let ts = 0
    for (const p of ap) ts = Math.max(ts, ix.ev[ix.at.get(p)!].ts)
    const aclSeq = mine >= 0 ? ix.ev[mine].seq : -1
    const seq = Math.max(aclSeq, this.maxContent.get(q.dev) ?? -1)
    const plan: Plan = { ap, ts, aclSeq, seq }
    if (mine >= 0) plan.aprev = ix.ids[mine]
    if (q.L === 'c') return plan
    if (q.t === 'chcfg') plan.remaining = aclRemaining(ix, ap, q.a, q.dev)
    const St = this.r.acl.stateOf(ap)
    const probe = { id: '', t: q.t, a: q.a, dev: q.dev, seq: 0, ap, ts, c: {} } as AclEv
    if (idOp(probe, St.facts)) {
      const h = identityHead(q.a, pastOf(ix, ap), q.t === 'primary_rotate', St.FI)
      if (h.iprev !== undefined) plan.iprev = h.iprev
    }
    const target =
      q.t === 'kick' || q.t === 'ban' || (q.t === 'revoke' && q.to !== q.a)
        ? q.to
        : q.t === 'leave' || q.t === 'revoke'
          ? q.a
          : undefined
    if (target !== undefined) {
      const seen: Record<string, number> = {}
      for (const v of St.facts.devs.get(target) ?? []) seen[v] = this.maxSeq(v)
      plan.seen = seen
    }
    // A device revocation's watermark: the highest seq of that device held here.
    if (q.t === 'device_revoke' && q.to) plan.seen = { [q.to]: this.maxSeq(q.to) }
    // A rotation's watermark covers every device of its identity that its past introduces.
    if (q.t === 'primary_rotate') {
      const seen: Record<string, number> = {}
      const { bits } = ix.closure(ap)
      for (const x of ix.introBy.get(q.a) ?? [])
        if ((bits[x >>> 5] >>> (x & 31)) & 1)
          for (const v of introduces(ix.ev[x])) if (v !== q.dev) seen[v] = this.maxSeq(v)
      plan.seen = seen
    }
    return plan
  }

  // The highest seq of device v this replica holds, ACL or content (-1: none).
  maxSeq(v: string) {
    const ix = this.r.acl.ix
    let m = this.maxContent.get(v) ?? -1
    for (const i of ix.byDev.get(v) ?? []) m = Math.max(m, ix.ev[i].seq)
    return m
  }

  // ----- Rendering and serving -----

  // Content: whether and how it shows. An ACL event (a join or leave line): shown while a grant is
  // live or a deny is effective.
  followReports(versions: Record<string, string>) {
    return this.view().followReports(versions)
  }

  display(ids: readonly string[], me?: string): (Shown | null)[] {
    const v = this.view()
    const readForum = FORUMS_ENABLED ? v.forumReader(this.bodiless, me) : null
    const ix = this.r.acl.ix
    const fe = this.r.acl.evaluation()
    return ids.map(id => {
      const m = v.byIdOf(id)
      if (!m) {
        const i = ix.at.get(id)
        if (i === undefined) return null
        const e = ix.ev[i]
        // A ban of someone who wasn't a member removes nobody from the member list.
        const ok =
          (ix.isD[i] ? fe.isEffI(i) : !fe.isVoidI(i)) &&
          (e.t !== 'ban' || ix.rec[i].local.facts.mem.has(e.c.to))
        return {
          hidden: ok ? null : { why: 'cut', at: ix.k(i) },
          edit: null,
          reactions: ok
            ? v.lineReactions(i).map(r => ({ id: r.id, a: r.a, key: String(r.c?.key) }))
            : [],
          pin: null,
          everyone: false,
          ...(e.t === 'store' ? { store: this.r.state().facts.storeWrites.has(id) } : {}),
        }
      }
      const why = v.hidden(m)
      const forum = !why && readForum ? readForum(m) : undefined
      const hidden: Hidden | null = forum === null ? { why: 'forum' } : why
      if (hidden) {
        const follow = m.t === 'fcopy' && hidden.why === 'redacted' ? v.followLabel(m) : null
        return {
          hidden,
          edit: null,
          reactions: [],
          pin: null,
          everyone: false,
          ...(follow ? { follow } : {}),
        }
      }
      const pin = v.pinOf(m)
      const edits = v.editsOf(m)
      const out: Shown = {
        hidden: null,
        ...(forum ? { forum } : {}),
        edit: forum?.post?.wikiEdit ?? edits.body?.id ?? null,
        reactions: v.reactions(m).map(r => ({ id: r.id, a: r.a, key: String(r.c?.key) })),
        pin: pin ? { id: pin.id, on: pin.c?.on === true } : null,
        everyone: v.mentionsEveryone(m),
      }
      const pollEffects = v.pollEffects(m)
      if (pollEffects.length) out.pollEffects = pollEffects
      const hook = v.hookOf(m)
      if (hook) out.hook = hook
      const guest = v.guestOf(m)
      if (guest) out.guest = guest
      if (m.t === 'fcopy') out.follow = v.followLabel(m) ?? undefined
      if (m.t === 'fstate') out.followStatus = v.followStatus(m) ?? undefined
      const publication = v.publication(m)
      if (publication) out.publication = publication
      const groups = v.groupRights(m)
      if (groups) out.groups = groups
      const visibility = v.previewChoice(m)
      if (visibility) out.previewChoice = { id: visibility.id, hidden: visibility.hidden }
      const removed = v.removedCards(m)
      if (removed.length) out.removedCards = removed
      if (edits.cards && edits.cards.id !== out.edit) out.cardEdit = edits.cards.id
      if (edits.alts && edits.alts.id !== out.edit) out.altEdit = edits.alts.id
      if (m.t === 'revent') out.roomEvent = v.schedulesStage(m)
      if (m.t === 'pin')
        out.pins = mayPin(v.stateOf(m).facts, m.a, typeof m.c?.ch === 'string' ? m.c.ch : '')
      return out
    })
  }

  // Which of `ids` belong to X's history under history `joined`: content whose position
  // holds the live join that starts X's membership (and, for an edit, reaction or pin, its
  // target too), and ACL events (join and leave lines) that have it in their past.
  // Content of a channel X holds Read history in belongs to it whole.
  history(X: string, ids: readonly string[]): boolean[] {
    const v = this.view()
    const ix = this.r.acl.ix
    const fe = this.r.acl.evaluation()
    const F = this.r.state().facts
    const setting = F.setting?.history
    const joined = setting !== undefined && setting !== 'shared'
    const whole = new Map<string, boolean>()
    const reads = (ch: unknown) => {
      if (typeof ch !== 'string') return false
      let ok = whole.get(ch)
      if (ok === undefined) whole.set(ch, (ok = readsHistory(F, X, ch, joined)))
      return ok
    }
    const rem = ix.remEv.get(X) ?? []
    const joins = (ix.memEv.get(X) ?? []).filter(
      g =>
        fe.inS(g) &&
        !fe.isVoidI(g) &&
        rem.every(r => !fe.inS(r) || !fe.isEffI(r) || ix.before(r, g))
    )
    const aclInHistory = (i: number) => ix.ev[i].a === X || joins.some(g => g === i || ix.has(i, g))
    return ids.map(id => {
      const m = v.byIdOf(id)
      if (!m) {
        const i = ix.at.get(id)
        return i !== undefined && aclInHistory(i)
      }
      const t = typeof m.c?.target === 'string' ? m.c.target : null
      // System lines use the room's history floor, even with Read history in this channel.
      const line = m.t === 'react' && t !== null ? ix.at.get(t) : undefined
      if (line !== undefined && !aclInHistory(line)) return false
      if (rulesOf(F.rules) >= RULES_HISTORY && reads(m.c?.ch)) return true
      if (!v.inHistory(m, X)) return false
      if (t === null || m.t === 'redact' || line !== undefined) return true
      const tm = v.byIdOf(t)
      return !!tm && v.inHistory(tm, X)
    })
  }

  // ACL backfill: the admitted events in C(from) that are not in C(have), oldest first.
  aclDiff(from: readonly string[], have: readonly string[], limit: number): string[] {
    const ix = this.r.acl.ix
    const H = this.r.acl.headers()
    // held events; a header the peer has stands for the held events in its past
    const f = from.filter(id => this.r.indexed(id))
    if (!f.length) return []
    const h = have.flatMap(id => {
      if (this.r.indexed(id)) return [id]
      const k = H?.at.get(id)
      return k === undefined ? [] : H!.list[k].fr.map(x => ix.ids[x])
    })
    const want = ix.closure(f).bits
    const got = ix.closure(h).bits
    const out: string[] = []
    for (let i = 0; i < ix.n && out.length < limit; i++) {
      const w = i >>> 5
      const b = 1 << (i & 31)
      if (want[w] & b && !(got[w] & b)) out.push(ix.ids[i])
    }
    return out
  }

  // Whether `ik` outranks `other` in the current state (the page's kick and ban buttons).
  outranks(ik: string, other: string) {
    const F = this.r.state().facts
    return outranksIn(F, ik, other)
  }

  // ----- Flows -----

  counted(ids: readonly string[]): boolean[] {
    return flows.counted(ctx(this), ids)
  }

  stopped(ids: readonly string[]): boolean[] {
    return flows.stopped(ctx(this), ids)
  }

  carried(up: string): Carried | null {
    return flows.carried(ctx(this), up)
  }

  outside(me: string, up: string, exclude: readonly string[] = []): Reapply[] {
    return flows.outside(ctx(this), me, up, exclude)
  }

  admissible(me: string, list: readonly Reapply[]): Reapply[] {
    return flows.admissible(ctx(this), me, list)
  }

  reapply(me: string, exclude: readonly string[] = []): Reapply[] {
    return flows.reapply(ctx(this), me, exclude)
  }

  disown(ik: string, dk: string, witnesses: readonly string[], own = -1): Disowned {
    return flows.disown(ctx(this), ik, dk, witnesses, own)
  }

  // ----- Storage -----

  drops(mine?: string): Drops {
    return storage.drops(ctx(this), mine)
  }

  proofs(q: { a: string; dev: string; ikh: string }, devs?: readonly string[]): ProofCand[] {
    return storage.proofs(ctx(this), q, devs)
  }

  purgeable(only?: readonly string[]): Purgeable {
    return storage.purgeable(ctx(this), only)
  }

  wanted(): string[] {
    return storage.wanted(ctx(this))
  }

  restorable(ids: readonly string[], viewed: boolean): boolean[] {
    return storage.restorable(ctx(this), ids, viewed)
  }

  private shows(id: string) {
    return storage.shows(ctx(this), id)
  }

  unhold(ids: readonly string[]) {
    return storage.unhold(ctx(this), ids)
  }

  bodies(ids: readonly string[], have: boolean, evicted = false) {
    return storage.bodies(ctx(this), ids, have, evicted)
  }

  private evict(id: string, on: boolean) {
    return storage.evict(ctx(this), id, on)
  }

  acks(me: string): string[] {
    return storage.acks(ctx(this), me)
  }

  // The time of `a`'s latest held message in `ch` (slow mode), or null.
  lastSent(a: string, ch: string, root?: string): number | null {
    if (this.r.acl.ix.genesis < 0 || this.r.unknownRules !== undefined) return null
    return this.view().lastIn(a, ch, root)
  }

  // Whether `ik` may be sent content of these channels (Discord order: owners and
  // Manage channels see every channel); '': content of no channel; null: a copy without its body,
  // whose channel can't be read, goes only to those who can view every channel.
  viewable(ik: string, chs: readonly (string | null)[]): boolean[] {
    const ix = this.r.acl.ix
    if (ix.genesis < 0 || this.r.unknownRules !== undefined) return chs.map(() => false)
    const F = this.r.state().facts
    let every: boolean | undefined
    const all = () => [...F.channels].every(([id, c]) => c.gone === true || canView(F, ik, id))
    return chs.map(ch => (ch === null ? (every ??= all()) : ch === '' || canView(F, ik, ch)))
  }
}
