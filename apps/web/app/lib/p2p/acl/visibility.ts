import { defaultForum, FORUMS_ENABLED, type ForumActor } from '../../forum/rules'
import { countVotes, resolvePost, type ForumFields, type PostOp, type VoteOp } from '../forum_ops'
import { afterRoleDenies } from './facts'
import type { CopyClaim, EditClaim } from '../follow_proof'
import { followFrontier, FollowCopies } from '../follow_projection'
import { followOf } from '../follow_records'
import { signedRoles, type GroupRights } from '../group_mentions'
import { channelTakes, mayPublish } from '../../channel_follows'
import { publicationOf } from '../announcements'
import { latestPreview, previewChoice, type PreviewChoice } from '../preview_visibility'
import { emojiKey } from '../../reaction_key'
import { previewHidden, removedCardKey, shownReaction } from '../content'
import { isRemoval, purgeNames, readPurge, type Purge } from '../purge'
import { hookOf, postMark, type RoomHook } from '../hooks'
import { isGuestId } from '../guest_mod'
import { parseVisitors } from '../visitors'
import { systemLine, systemOf, type SystemContent } from '../state'
import type { ProofHeader } from './admit'
import { SEAL } from '../event_v2'
import { offParts, partsOf, roomSwitches } from '../../features/parts'
import { resolvedChoices } from '../../features/register'
import type { AclState } from './cache'
import { CauseView, Mono, type Anchor, type FastEval } from './eval'
import type { EvalResult, Facts } from './facts'
import { EMPTY, type Ix } from './reach'
import { uncontested, witnessed } from './storage'
import {
  banWipes,
  CHANNELS,
  MESSAGES,
  channelPerms,
  permsQ,
  readsHistory,
  canView,
  canSend,
  cmp,
  CONTENT_PIN,
  CONTENT_POLL_STATE,
  CONTENT_REDACT,
  exposedTo,
  gt,
  mayDelete,
  managesFollows,
  managesHooks,
  mayMentionEveryone,
  mayPin,
  minR,
  quantumRules,
  rank,
  schedulesStage,
  skipsSlowMode,
  textOnlyChannel,
  visitorSends,
  type AclContent,
  type AclEv,
  type Rank,
} from './rules'

// Content visibility: content never affects the ACL state; whether a held content
// event shows is a function of the final ACL state and the content held. Also the display rules
// of redactions, pins, edits and reactions, and the history point.

export interface ContentEv {
  forum?: ForumFields
  id: string
  t: string
  a: string
  dev: string
  seq: number
  ap: string[]
  cprev?: string
  prev?: string[]
  copy?: CopyClaim
  followEdit?: EditClaim
  ts: number
  c: Record<string, unknown> | null
  // A rules-6 seal: its identity's hybrid key.
  ikh?: string
  // Presence of gated parts while the full content is kept on disk.
  parts?: readonly string[]
}

export type Hidden =
  | { why: 'forum' }
  | { why: 'fork' }
  // Rules 6: a content event its device's seal leaves out (another one holds its place in the
  // sealed chain, or it is built on one that is left out). Nobody is blamed for it.
  | { why: 'excluded' }
  | { why: 'unsealed' }
  | { why: 'revoked'; by: string }
  | { why: 'cut'; at: Rank }
  | { why: 'removed'; by: string }
  | { why: 'wipe'; by: string }
  | { why: 'redacted'; by: string }
  | { why: 'slow' }
  | { why: 'dup' }
  | { why: 'follow' }
  | { why: 'intake' }
  | { why: 'off'; key: string }
  // A bridge's post for a guest where guests may not send.
  | { why: 'guest' }

// An evidence pair against one device, across both layers (E1, E2, E3), with the fork point
// it gives (`f`), as a proof carries it.
export interface Evidence {
  f: number
  x: ProofHeader
  y: ProofHeader
}

const B0 = BigInt(0)
const B1 = BigInt(1)
const EMPTYSET = new Set<number>()
const EMPTY_EVS: ContentEv[] = []
const target = (m: ContentEv) => (typeof m.c?.target === 'string' ? (m.c.target as string) : null)
const later = (x: ContentEv, y: ContentEv) => x.ts > y.ts || (x.ts === y.ts && x.id > y.id)
// A targeting event acts only in its target's channel (admission checked its own `ch`).
const sameCh = (t: ContentEv, r: ContentEv) => typeof t.c?.ch === 'string' && r.c?.ch === t.c.ch
const chOf = (m: ContentEv) => (typeof m.c?.ch === 'string' ? m.c.ch : '')
// Whether the author of `m` is timed out when it is signed, in its admission state `F`.
const timedOutAt = (F: Pick<Facts, 'timeouts'>, m: ContentEv) =>
  (F.timeouts.get(m.a) ?? -Infinity) > m.ts
const systems = new WeakMap<Facts, SystemContent>()
function systemAt(facts: Facts) {
  const cached = systems.get(facts)
  if (cached) return cached
  const sys = systemOf(
    {
      settings: facts.setting ?? null,
      rules: facts.rules ?? null,
      channels: Object.fromEntries(facts.channels),
    },
    { name: 1, topic: 0 }
  )
  systems.set(facts, sys)
  return sys
}

const switchesAt = (facts: Facts, ch: string) =>
  roomSwitches(
    resolvedChoices(facts.features),
    null,
    resolvedChoices(facts.channelFeatures.get(ch)) ?? {},
    textOnlyChannel(facts.rules, facts.channels.get(ch))
  )
const postKey = (m: ContentEv) => {
  const mark = m.t === 'msg' ? postMark(m.c) : null
  return mark ? `${mark.hook}\u0001${mark.hp}` : null
}
const msgKey = (m: ContentEv) =>
  m.t === 'msg' && typeof m.c?.ch === 'string' ? `${m.a}\u0001${m.c.ch}` : null
// Where m goes in a list by (ts, id): the first entry not before it.
const slot = (l: readonly ContentEv[], m: ContentEv) => {
  let lo = 0
  let hi = l.length
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    if (later(m, l[mid])) lo = mid + 1
    else hi = mid
  }
  return lo
}

// Rules 6: one seal's walk down its device's `cprev` chain, through the held events: the events
// it reaches, and the device's seqs it fixes, from its lowest held event (or the start, where the
// chain begins) to the seal.
interface Walk {
  ids: Set<string>
  lo: number
  hi: number
  head: string
}

// What a device's seals vouch for: the events their walks reach, which event follows each
// predecessor in them (`''` for the chain's first), and where two walks contradict each other in a
// stretch both fix (the device's own fork: its seq and two events).
interface Sealed {
  covered: Set<string>
  walks: Walk[]
  next: Map<string, string>
  fork: { at: number; pair: [string, string] } | null
}

// A device whose seals head more walks than this is forked at its lowest contradiction found.
const WALKS_MAX = 16

export class ContentView {
  private fe: FastEval
  private ix: Ix
  private S: EvalResult
  private byId = new Map<string, ContentEv>()
  private follows = new FollowCopies()
  private statusEvents = new Map<string, ContentEv[]>()
  private byDev = new Map<string, ContentEv[]>()
  private byAuthor = new Map<string, ContentEv[]>()
  // Messages by author and channel, by (ts, id) (slow mode).
  private msgs = new Map<string, ContentEv[]>()
  private aimed = new Map<string, ContentEv[]>()
  // Purges as they read, and the ones that cover a range, by channel.
  private purges = new Map<string, Purge>()
  // Messages that carry a webhook post, by webhook and post id.
  private posts = new Map<string, ContentEv[]>()
  private ranged = new Map<string, ContentEv[]>()
  private marks = new Map<string, { r: number; seen: number }[]>()
  private memo = new Map<string, Hidden | null>()
  private busy = new Set<string>()
  private fcMemo = new Map<string, number>()
  private sealMemo = new Map<string, Sealed>()
  private exclMemo = new Map<string, boolean>()
  // Held content events by the predecessor their `cprev` names.
  private byPrev = new Map<string, ContentEv[]>()
  private cl = new Map<string, { bits: Uint32Array; hi: number }>()
  private anchors = new Map<string, Anchor>()

  constructor(
    public acl: AclState,
    contents: Iterable<ContentEv>
  ) {
    this.S = acl.state()
    this.fe = acl.evaluation()
    this.ix = acl.ix
    for (const m of contents) this.index(m)
    this.indexMarks()
  }

  private index(m: ContentEv) {
    this.byId.set(m.id, m)
    this.follows.add(m)
    if (m.t === 'fstate' && typeof m.c?.f === 'string') {
      const events = this.statusEvents.get(m.c.f)
      if (events) events.push(m)
      else this.statusEvents.set(m.c.f, [m])
    }
    const l = this.byDev.get(m.dev)
    if (l) l.push(m)
    else this.byDev.set(m.dev, [m])
    if (m.cprev !== undefined) {
      const kids = this.byPrev.get(m.cprev)
      if (kids) kids.push(m)
      else this.byPrev.set(m.cprev, [m])
    }
    const la = this.byAuthor.get(m.a)
    if (la) la.push(m)
    else this.byAuthor.set(m.a, [m])
    const k = msgKey(m)
    if (k !== null) {
      const l = this.msgs.get(k)
      if (l) l.splice(slot(l, m), 0, m)
      else this.msgs.set(k, [m])
    }
    const aim = (t: string) => {
      const a = this.aimed.get(t)
      if (a) a.push(m)
      else this.aimed.set(t, [m])
    }
    const t = target(m)
    if (t !== null) aim(t)
    const post = postKey(m)
    if (post !== null) {
      const l = this.posts.get(post)
      if (l) l.push(m)
      else this.posts.set(post, [m])
    }
    const purge = m.t === 'purge' ? readPurge(m.c) : null
    if (purge) {
      this.purges.set(m.id, purge)
      if (purge.ids) for (const id of purge.ids) aim(id)
      else {
        const l = this.ranged.get(chOf(m))
        if (l) l.push(m)
        else this.ranged.set(chOf(m), [m])
      }
    }
  }

  // The purges that may name t: the ones listing it, and the ranges of its channel.
  private purgesOf(t: ContentEv): ContentEv[] {
    if (t.t !== 'msg') return EMPTY_EVS
    const listed = (this.aimed.get(t.id) ?? EMPTY_EVS).filter(r => r.t === 'purge')
    const ranged = this.ranged.get(chOf(t))
    return ranged ? [...listed, ...ranged] : listed
  }

  // Whether purge r names t, from someone who could read its channel when signing it (whether
  // they may delete t aside).
  private names(r: ContentEv, t: ContentEv): boolean {
    const p = this.purges.get(r.id)
    return (
      !!p &&
      canView(this.stateOf(r).facts, r.a, chOf(r)) &&
      purgeNames(p, r.ts, {
        id: t.id,
        ts: t.ts,
        author: t.a,
        thread: typeof t.c?.thread === 'string' ? t.c.thread : null,
      })
    )
  }

  private indexMarks() {
    this.marks.clear()
    for (const { r, dev, seen } of this.fe.marks) {
      const l = this.marks.get(dev)
      if (l) l.push({ r, seen })
      else this.marks.set(dev, [{ r, seen }])
    }
  }

  // The ACL state changed: what follows from it is worked out again; the content stays indexed.
  rebase() {
    this.S = this.acl.state()
    this.fe = this.acl.evaluation()
    this.memo.clear()
    this.baseMemo.clear()
    this.fcMemo.clear()
    this.sealMemo.clear()
    this.exclMemo.clear()
    this.aclM.clear()
    this.anchors.clear()
    this.hideMemo.clear()
    this.indexMarks()
  }

  // Content storage let go of: out of every index (each list touched filtered once), and everything
  // worked out from what was held forgotten.
  remove(ids: Iterable<string>) {
    const gone = new Map<string, ContentEv>()
    for (const id of ids) {
      const m = this.byId.get(id)
      if (m) gone.set(id, m)
    }
    if (!gone.size) return
    const touched = new Map<Map<string, ContentEv[]>, Set<string>>()
    const touch = (map: Map<string, ContentEv[]>, key: string) => {
      let s = touched.get(map)
      if (!s) touched.set(map, (s = new Set()))
      s.add(key)
    }
    for (const m of gone.values()) {
      this.byId.delete(m.id)
      this.follows.remove(m)
      if (m.t === 'fstate' && typeof m.c?.f === 'string') touch(this.statusEvents, m.c.f)
      touch(this.byDev, m.dev)
      touch(this.byAuthor, m.a)
      if (m.cprev !== undefined) touch(this.byPrev, m.cprev)
      const k = msgKey(m)
      if (k !== null) touch(this.msgs, k)
      const t = target(m)
      if (t !== null) touch(this.aimed, t)
      const post = postKey(m)
      if (post !== null) touch(this.posts, post)
      const purge = this.purges.get(m.id)
      if (purge) {
        this.purges.delete(m.id)
        if (purge.ids) for (const id of purge.ids) touch(this.aimed, id)
        else touch(this.ranged, chOf(m))
      }
    }
    for (const [map, keys] of touched)
      for (const key of keys) {
        const kept = (map.get(key) ?? EMPTY_EVS).filter(x => !gone.has(x.id))
        if (kept.length) map.set(key, kept)
        else map.delete(key)
      }
    this.memo.clear()
    this.baseMemo.clear()
    this.fcMemo.clear()
    this.sealMemo.clear()
    this.exclMemo.clear()
    this.cl.clear()
    this.anchors.clear()
    this.hideMemo.clear()
    this.aclM.clear()
  }

  // A content event held from now on. What its arrival can change is forgotten: the fork point of
  // its device (and so its device's events), and its target's visibility up the target chain.
  add(m: ContentEv) {
    if (this.byId.has(m.id)) return
    const before = this.fcMemo.get(m.dev)
    this.index(m)
    this.fcMemo.delete(m.dev)
    // Rules 6: a seal, or an event others of its device were waiting for (a gap filled, or one
    // arriving after its successors), can change what the device's seals vouch for and leave out.
    const resealed = this.quantum() && (m.t === SEAL || this.byPrev.has(m.id))
    if (resealed) this.sealMemo.delete(m.dev)
    const up = (id: string | null) => {
      const seen = new Set<string>()
      while (id !== null && !seen.has(id)) {
        seen.add(id)
        this.memo.delete(id)
        const x = this.byId.get(id)
        id = x ? target(x) : null
      }
    }
    const invalidate = (event: ContentEv) => {
      up(event.id)
      const purge = this.purges.get(event.id)
      if (purge?.ids) for (const id of purge.ids) up(id)
      else if (purge) this.memo.clear()
    }
    if (resealed || (before !== undefined && this.forkPoint(m.dev) !== before)) {
      for (const y of this.byDev.get(m.dev) ?? []) {
        this.baseMemo.delete(y.id)
        this.exclMemo.delete(y.id)
        invalidate(y)
      }
      for (const y of this.byAuthor.get(m.a) ?? []) this.memo.delete(y.id)
    }
    invalidate(m)
    const post = postKey(m)
    if (post !== null) for (const x of this.posts.get(post) ?? EMPTY_EVS) this.memo.delete(x.id)
    // A removal may arrive before its target. Its authority then gains the target's author.
    for (const r of this.aimed.get(m.id) ?? []) {
      if (r.t !== 'redact' && r.t !== 'unembed' && r.t !== 'poll_state') continue
      this.anchors.delete(`t|${r.id}`)
      this.baseMemo.delete(r.id)
      up(r.id)
    }
    // Slow mode: the author's next messages in its channel, up to the first that counts as a
    // previous message, measure from it now.
    const k = msgKey(m)
    const l = k === null ? undefined : this.msgs.get(k)
    if (l)
      for (let i = slot(l, m) + 1; i < l.length; i++) {
        this.memo.delete(l[i].id)
        if (!this.base(l[i])) break
      }
  }

  // C(ap) as a bitset over the index, and one past its highest index.
  private closure(ap: readonly string[]) {
    const key = [...new Set(ap)].sort().join(',')
    let c = this.cl.get(key)
    if (!c) {
      const { bits } = this.ix.closure(ap)
      let hi = 0
      for (const p of ap) hi = Math.max(hi, this.ix.at.get(p)! + 1)
      this.cl.set(key, (c = { bits, hi }))
    }
    return c
  }
  private inC(m: ContentEv, x: number) {
    const { bits } = this.closure(m.ap)
    return x < bits.length * 32 && ((bits[x >>> 5] >>> (x & 31)) & 1) === 1
  }
  // t.ap ⊆ C(r.ap): r's position is at or after t's.
  private after(t: ContentEv, r: ContentEv) {
    return t.ap.every(p => {
      const i = this.ix.at.get(p)
      return i !== undefined && this.inC(r, i)
    })
  }
  stateOf(m: ContentEv): EvalResult {
    return this.acl.contentStateOf(m.ap)
  }
  // The authority anchor of a content event: its position C(m.ap), its admission state St(m), and
  // its authority: that of a mark (Mem and Dev), or with `typed` what a redaction or a pin of
  // another member's message relies on (rules.ts CONTENT_REDACT, CONTENT_PIN). `of`: the message
  // a purge is read against, one of the many it may name.
  private anchor(m: ContentEv, typed: boolean, of?: ContentEv): Anchor {
    const key = of ? `p|${m.id}|${of.a}` : `${typed ? 't' : 'm'}|${m.id}`
    let a = this.anchors.get(key)
    if (!a) {
      const lo = this.stateOf(m)
      const { hi } = this.closure(m.ap)
      const t = target(m)
      const tm = of ?? (t === null ? undefined : this.byId.get(t))
      const e: AclEv = {
        id: m.id,
        t: !typed
          ? 'mark'
          : (m.t === 'redact' || m.t === 'unembed' || m.t === 'purge') && tm
            ? CONTENT_REDACT
            : m.t === 'poll_state' && tm
              ? CONTENT_POLL_STATE
              : m.t === 'pin'
                ? CONTENT_PIN
                : 'mark',
        a: m.a,
        dev: m.dev,
        seq: m.seq,
        ap: m.ap,
        ts: m.ts,
        c: {
          ...(tm ? { to: tm.a } : {}),
          ...(typed && typeof m.c?.ch === 'string' ? { ch: m.c.ch } : {}),
        } as AclContent,
      }
      const li = lo.idx && lo.idx.ix === this.ix ? lo.idx : undefined
      a = { e, inB: x => this.inC(m, x), hi, lo, li }
      this.anchors.set(key, a)
    }
    return a
  }

  // Fc(dev): the content-layer fork point, from the ACL fork point and the held evidence: two
  // events at one seq, two content events with one cprev, and a content event past an ACL event of
  // its device that its position does not hold. From rules 6 only evidence its identity signed
  // counts: content its seals vouch for (two walks that contradict each other, or vouched content
  // against a control event); what else contradicts them is left out (`excluded`), and content
  // neither vouches for nor leaves out proves nothing.
  forkPoint(dev: string): number {
    let f = this.fcMemo.get(dev)
    if (f !== undefined) return f
    f = this.S.F.get(dev) ?? Infinity
    if (this.quantum()) {
      const sealed = this.sealedOf(dev)
      if (sealed.fork) f = Math.min(f, sealed.fork.at)
      for (const y of this.byDev.get(dev) ?? [])
        if (sealed.covered.has(y.id)) f = Math.min(f, this.aclClash(y))
      this.fcMemo.set(dev, f)
      return f
    }
    const bySeq = new Set<number>()
    const byPrev = new Map<string, number>()
    for (const y of this.byDev.get(dev) ?? []) {
      if (bySeq.has(y.seq)) f = Math.min(f, y.seq)
      bySeq.add(y.seq)
      const pk = y.cprev ?? ''
      const s2 = byPrev.get(pk)
      if (s2 !== undefined) {
        f = Math.min(f, s2, y.seq)
        byPrev.set(pk, Math.min(s2, y.seq))
      } else byPrev.set(pk, y.seq)
      f = Math.min(f, this.aclClash(y))
    }
    this.fcMemo.set(dev, f)
    return f
  }

  // Where content event y contradicts its device's ACL events: one at its seq, or one below it
  // that its position does not hold (the lowest such above the highest it holds); else Infinity.
  private aclClash(y: ContentEv): number {
    const acl = this.aclOf(y.dev)
    let f = Infinity
    for (let k = acl.length - 1; k >= 0; k--) {
      const x = acl[k]
      if (x.e.seq === y.seq) f = Math.min(f, y.seq)
      if (x.e.seq >= y.seq) continue
      if (x.i >= 0 && this.inC(y, x.i)) break
      f = Math.min(f, x.e.seq)
    }
    return f
  }

  private quantum() {
    return quantumRules(this.S.facts.rules)
  }

  // Rules 6: what device `dev`'s seals vouch for, from the held content. Each seal no later
  // seal's walk reached heads a walk.
  private sealedOf(dev: string): Sealed {
    let out = this.sealMemo.get(dev)
    if (out) return out
    const mine = this.byDev.get(dev) ?? EMPTY_EVS
    const seals = mine
      .filter(m => m.t === SEAL)
      .sort((a, b) => b.seq - a.seq || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
    const covered = new Set<string>()
    const walks: Walk[] = []
    for (const s of seals) {
      if (covered.has(s.id) || walks.length >= WALKS_MAX) continue
      const ids = new Set<string>()
      let lo = s.seq
      for (let x: ContentEv | undefined = s; x && !ids.has(x.id);) {
        ids.add(x.id)
        lo = x.seq
        if (x.cprev === undefined) {
          lo = -Infinity
          break
        }
        const p = this.byId.get(x.cprev)
        x = p && p.dev === dev && p.seq < x.seq ? p : undefined
      }
      walks.push({ ids, lo, hi: s.seq, head: s.id })
      for (const id of ids) covered.add(id)
    }
    const next = new Map<string, string>()
    let fork: Sealed['fork'] = null
    const note = (at: number, a: string, b: string) => {
      if (!fork || at < fork.at) fork = { at, pair: [a, b] }
    }
    for (const w of walks)
      for (const id of w.ids) {
        const e = this.byId.get(id)!
        next.set(e.cprev ?? '', id)
        for (const v of walks)
          if (v !== w && e.seq >= v.lo && e.seq <= v.hi && !v.ids.has(id)) note(e.seq, id, v.head)
      }
    out = { covered, walks, next, fork }
    this.sealMemo.set(dev, out)
    return out
  }

  // Rules 6: whether m is positively left out by its device's seals: not vouched for, and in a
  // stretch a seal fixes, in the place of a vouched event's successor, against one of its
  // device's control events, or built on an event left out. Content past what any seal reached,
  // or below a gap in the chain held, is not decided.
  private excluded(m: ContentEv): boolean {
    if (!this.quantum()) return false
    const sealed = this.sealedOf(m.dev)
    const path: ContentEv[] = []
    const seen = new Set<string>()
    let out = false
    for (let x: ContentEv | undefined = m; x && !seen.has(x.id);) {
      const memo = this.exclMemo.get(x.id)
      if (memo !== undefined) {
        out = memo
        break
      }
      if (sealed.covered.has(x.id)) break
      seen.add(x.id)
      path.push(x)
      const taken = sealed.next.get(x.cprev ?? '')
      const at = x.seq
      if (
        sealed.walks.some(w => at >= w.lo && at <= w.hi) ||
        (taken !== undefined && taken !== x.id) ||
        this.aclClash(x) < Infinity
      ) {
        out = true
        break
      }
      const p: ContentEv | undefined = x.cprev === undefined ? undefined : this.byId.get(x.cprev)
      x = p && p.dev === x.dev ? p : undefined
    }
    for (const x of path) this.exclMemo.set(x.id, out)
    return out
  }

  // The ACL events of a device as evidence, by seq: those of S (`i`), and the headers of dropped
  // ones outside the index (i = -1; no held position has one in its past).
  private aclM = new Map<string, { i: number; id: string; e: AclEv }[]>()
  private aclOf(dev: string) {
    let l = this.aclM.get(dev)
    if (l) return l
    const ix = this.ix
    const H = this.acl.headers()
    l = (ix.byDev.get(dev) ?? EMPTY)
      .filter(i => this.fe.inS(i))
      .map(i => ({ i, id: ix.ids[i], e: ix.ev[i] }))
    for (const k of H?.byDev.get(dev) ?? EMPTY) {
      const e = H!.list[k].ev
      l.push({ i: -1, id: e.id, e })
    }
    l.sort((x, y) => x.e.seq - y.e.seq)
    this.aclM.set(dev, l)
    return l
  }

  visible(m: ContentEv): boolean {
    return this.hidden(m) === null
  }

  hidden(m: ContentEv): Hidden | null {
    if (m.t === 'fcopy' && !this.followLabel(m)) return { why: 'follow' }
    const memo = this.memo.get(m.id)
    if (memo !== undefined) return memo
    if (this.busy.has(m.id)) return null
    this.busy.add(m.id)
    const h = this.decide(m)
    this.busy.delete(m.id)
    this.memo.set(m.id, h)
    return h
  }

  private decide(m: ContentEv): Hidden | null {
    const b = this.base(m)
    if (b) return b
    if (isRemoval(m.t) && this.quantum() && !this.sealedOf(m.dev).covered.has(m.id))
      return { why: 'unsealed' }
    const r = this.redactedBy(m)
    if (r) return { why: 'redacted', by: r.id }
    if (this.guestRefused(m)) return { why: 'guest' }
    if (this.slowed(m)) return { why: 'slow' }
    if (this.repeatedPost(m)) return { why: 'dup' }
    const off = this.offPart(m)
    if (off) return { why: 'off', key: off }
    return null
  }

  // The webhook a message posts as: the one its `hook` names in St(m), when the message is in
  // that webhook's channel, its author is the webhook's keeper and manages webhooks there. Any
  // other message that names a webhook shows as its author's own.
  hookOf(m: ContentEv): RoomHook | null {
    const mark = m.t === 'msg' ? postMark(m.c) : null
    if (!mark) return null
    const F = this.stateOf(m).facts
    const hook = hookOf(F.hooks.get(mark.hook))
    return hook && hook.keeper === m.a && hook.ch === chOf(m) && managesHooks(F, m.a) ? hook : null
  }

  // The guest a message posts for: its `g`, when its author is a bridge the room lists in St(m),
  // the room lets guests send there, and a member without roles may send in its channel. Any
  // other message that names a guest shows as its author's own.
  guestOf(m: ContentEv): string | null {
    const g = m.t === 'msg' ? m.c?.g : undefined
    if (!isGuestId(g)) return null
    const F = this.stateOf(m).facts
    const v = parseVisitors(F.visitors ?? null)
    return v.bridges.includes(m.a) && v.chat && visitorSends(F, chOf(m)) ? g : null
  }

  // A post of a listed bridge that names a guest the room does not take text from shows nowhere.
  private guestRefused(m: ContentEv): boolean {
    if (m.t !== 'msg' || m.c?.g === undefined) return false
    const v = parseVisitors(this.stateOf(m).facts.visitors ?? null)
    return v.bridges.includes(m.a) && this.guestOf(m) === null
  }

  // A webhook post two devices of its keeper both signed shows once: the first by (ts, id) of
  // the copies that post as the webhook and are not hidden for their device or membership.
  private repeatedPost(m: ContentEv): boolean {
    const key = postKey(m)
    if (key === null || !this.hookOf(m)) return false
    return (this.posts.get(key) ?? EMPTY_EVS).some(
      x => x.id !== m.id && later(m, x) && !this.base(x) && this.hookOf(x) !== null
    )
  }

  private mayDeliver(m: ContentEv) {
    const ch = chOf(m)
    const f = this.stateOf(m).facts
    return (
      f.mem.has(m.a) &&
      canView(f, m.a, ch) &&
      (f.intake.get(ch)?.by !== 'managers' || managesFollows(f, m.a))
    )
  }

  private subscription(m: ContentEv) {
    if (!this.mayDeliver(m) || typeof m.c?.f !== 'string') return null
    const f = this.stateOf(m).facts
    const fol = followOf(f.fol.get(m.c.f))
    if (
      !fol ||
      fol.ch !== chOf(m) ||
      !f.mem.has(fol.keeper) ||
      !switchesAt(f, fol.ch).part('follow_in')
    )
      return null
    return fol
  }

  // Content parents retain cross-device order even when the two devices' clocks disagree.
  private signedBefore(a: ContentEv, b: ContentEv) {
    if (a.id === b.id) return false
    if (a.dev === b.dev) return a.seq < b.seq
    const open = [...(b.prev ?? []), ...(b.cprev ? [b.cprev] : [])]
    const seen = new Set<string>()
    while (open.length) {
      const id = open.pop()!
      if (id === a.id) return true
      if (seen.has(id)) continue
      seen.add(id)
      const m = this.byId.get(id)
      if (!m) continue
      if (m.dev === a.dev && m.seq > a.seq) return true
      if (m.prev) open.push(...m.prev)
      if (m.cprev) open.push(m.cprev)
    }
    return this.after(a, b) && !this.after(b, a)
  }

  followReports(versions: Record<string, string>) {
    const reports: Record<string, import('../../channel_follows').DeliveryState> = {}
    for (const [id, version] of Object.entries(versions)) {
      const events = this.statusEvents.get(id)
      if (!events) continue
      const winner = followFrontier(
        events.filter(e => this.followStatus(e)?.version === version),
        (a, b) => this.signedBefore(a, b),
        false
      )
      const report = winner && this.followStatus(winner)
      if (report) reports[id] = report.state
    }
    return reports
  }

  followStatus(m: ContentEv) {
    if (m.t !== 'fstate' || !this.mayDeliver(m) || typeof m.c?.f !== 'string' || !this.visible(m))
      return null
    const f = this.stateOf(m).facts,
      fol = followOf(f.fol.get(m.c.f)),
      stamp = f.followWrites.get('fol:' + m.c.f)
    if (!fol || fol.ch !== chOf(m) || typeof stamp?.event !== 'string') return null
    const s = m.c.s,
      why = m.c.why
    const state: import('../../channel_follows').DeliveryState | null =
      s === 'live'
        ? 'live'
        : s === 'paused' && why === 'source_off'
          ? { paused: why }
          : s === 'ended' &&
              (why === 'removed_by_source' ||
                why === 'source_deleted' ||
                why === 'not_announcement')
            ? { ended: why }
            : null
    return state ? { id: fol.id, version: stamp.event, state } : null
  }

  followLabel(m: ContentEv) {
    return this.follows.label(m, {
      subscription: e => this.subscription(e),
      delivers: e => this.mayDeliver(e),
      sound: e => !this.base(e) && !this.offPart(e),
      before: (a, b) => this.signedBefore(a, b),
    })
  }

  // Features (a display rule): an event with a part whose feature its room had turned off in
  // St(m) is hidden. Content written before the room turned it off, or concurrent with that,
  // shows.
  private offPart(m: ContentEv): string | null {
    const parts = m.parts ?? (m.c && partsOf(m.t, m.c))
    if (!parts?.length) return null
    return offParts(parts, switchesAt(this.stateOf(m).facts, chOf(m)))?.key ?? null
  }

  // The time of P's latest held message in `ch` that counts for slow mode (not hidden for its
  // device or membership, as `slowed` reads it).
  lastIn(P: string, ch: string, root?: string): number | null {
    const l = this.msgs.get(`${P}\u0001${ch}`) ?? []
    const forum = FORUMS_ENABLED && this.S.facts.channels.get(ch)?.kind === 'forum'
    for (let i = l.length - 1; i >= 0; i--) {
      if (forum && l[i].c?.thread !== root) continue
      if (!this.base(l[i])) return l[i].ts
    }
    return null
  }

  // Whether m is hidden for what its author's device and membership say (a fork, a revocation, a
  // cut, a removal, a wiping ban), apart from redactions and slow mode.
  private baseMemo = new Map<string, Hidden | null>()
  private base(m: ContentEv): Hidden | null {
    const memo = this.baseMemo.get(m.id)
    if (memo !== undefined) return memo
    const ix = this.ix
    let h: Hidden | null = null
    if (m.seq >= this.forkPoint(m.dev)) h = { why: 'fork' }
    else if (this.excluded(m)) h = { why: 'excluded' }
    else {
      for (const { r, seen } of this.marks.get(m.dev) ?? [])
        if (m.seq > seen) {
          h = { why: 'revoked', by: ix.ids[r] }
          break
        }
    }
    if (!h) {
      const cut = this.cascadeCut(m)
      if (cut) h = { why: 'cut', at: cut }
    }
    if (!h) {
      const removed = this.removedBy(m)
      if (removed !== null) h = { why: 'removed', by: ix.ids[removed] }
    }
    if (!h) {
      const wipe = this.wipedBy(m.a, m.ts)
      if (wipe !== null) h = { why: 'wipe', by: ix.ids[wipe] }
    }
    if (!h && m.t === 'msg' && this.ix.intakeEv.has(chOf(m))) {
      const intake = this.stateOf(m).facts.intake.get(chOf(m))
      if (intake && !channelTakes(intake.members !== false, true, true, 'member'))
        h = { why: 'intake' }
    }
    this.baseMemo.set(m.id, h)
    return h
  }

  // Slow mode (a display rule): a message sent inside its channel's slow-mode interval at its
  // position (`slow`, in seconds), measured by ts from its author's previous held message in that
  // channel, is hidden. Owners, Manage channels and Manage messages there are exempt. A previous
  // message counts unless it is hidden for its device or membership (`base`): a stolen or forked
  // device's hidden messages never hide its identity's own.
  private slowed(m: ContentEv): boolean {
    const ch = m.c?.ch
    if (m.t !== 'msg' || typeof ch !== 'string') return false
    const F = this.stateOf(m).facts
    const channel = F.channels.get(ch)
    const forum = FORUMS_ENABLED && channel?.kind === 'forum'
    const slow = forum && m.c?.thread ? F.forums?.get(ch)?.reply_slowmode : channel?.slow
    if (!Number.isSafeInteger(slow) || (slow as number) <= 0) return false
    // A bridge's guests each keep the channel's pace on their own.
    const g = this.guestOf(m)
    if (g === null && skipsSlowMode(F, m.a, ch)) return false
    const l = this.msgs.get(msgKey(m)!) ?? []
    let prev: ContentEv | undefined
    for (let i = slot(l, m) - 1; i >= 0 && !prev; i--)
      if (
        (!forum || l[i].c?.thread === m.c?.thread) &&
        !this.base(l[i]) &&
        (g === null || l[i].c?.g === g)
      )
        prev = l[i]
    return prev !== undefined && m.ts - prev.ts < (slow as number) * 1000
  }

  // The step-4 rule of Eval applied to m afterwards: at a stratum with cuts in C(m.ap), the cuts
  // that the causes m's author is exposed to make on their own break m's authority (Mem, Dev;
  // a redaction's or pin's Manage messages is read in St(m)), which the cuts above left
  // intact, at an effective stratum below the stratum's.
  private cascadeCut(m: ContentEv): Rank | null {
    const fe = this.fe
    const ix = this.ix
    const supports = [
      ...(ix.memEv.get(m.a) ?? EMPTY),
      ...(ix.unbanEv.get(m.a) ?? EMPTY),
      ...(ix.introEv.get(m.dev) ?? EMPTY),
    ]
    if (!supports.some(x => fe.cutOrd[x] >= 0)) return null
    const an = this.anchor(m, false)
    const km = rank(an.lo.facts, m.a)
    for (const info of fe.strataInfo) {
      const s = info.s
      if (!supports.some(x => fe.cutOrd[x] === s && this.inC(m, x))) continue
      let Um = B0
      info.causes.forEach((g, i) => {
        if (info.exposed(an.e, g)) Um |= B1 << BigInt(i)
      })
      if (Um === B0) continue
      const st = fe.above(info.kk)
      if (!new Mono(ix, an, st, null, EMPTYSET).authorized()) continue
      const N = (x: number) => fe.cutOrd[x] === s && this.inC(m, x) && info.inW(x, Um)
      if (new Mono(ix, an, st, N, EMPTYSET).authorized()) continue
      const ks = minR(km, new Mono(ix, an, st, N, this.highs(m, st.high)).me())
      if (cmp(ks, info.kk) < 0) return info.kk
    }
    return null
  }

  // The effective higher denies about m's author that m did not see as effective.
  private highs(m: ContentEv, high: (x: number) => boolean): Set<number> {
    const out = new Set<number>()
    for (const d of this.fe.relevantHighs(m.a)) if (high(d) && this.frontier(m, d)) out.add(d)
    return out
  }
  // frontier(m, d): m's position did not see d as effective.
  private frontier(m: ContentEv, d: number) {
    if (!this.inC(m, d)) return true
    const lo = this.stateOf(m)
    const li = lo.idx
    return !(li && li.ix.ids[d] === this.ix.ids[d] ? li.eff(d) : lo.eff.has(this.ix.ids[d]))
  }

  // A per-member deny of m's author (kick, ban, revoke of it, its own leave) that m did not see as
  // effective, past the remover's watermark for m's device, at or above m's effective stratum, to
  // which m's author is exposed (self-denies always), and that takes away m's authority.
  private removedBy(m: ContentEv): number | null {
    const ix = this.ix
    const fe = this.fe
    const ds = fe.againstMember(m.a)
    if (!ds.length) return null
    const an = this.anchor(m, true)
    const km = rank(an.lo.facts, m.a)
    for (const d of ds) {
      const de = ix.ev[d]
      if (!this.frontier(m, d)) continue
      if (!(m.seq > seenFor(de, m.dev))) continue
      const kk = ix.k(d)
      const st = fe.above(kk)
      const ks = minR(km, new Mono(ix, an, st, null, this.highs(m, st.high)).me())
      if (cmp(ks, kk) > 0) continue
      if (
        !ix.isSelfD[d] &&
        !exposedTo(an.e, de, ix.rec[d], new CauseView(ix, d, st, null).facts(), kk)
      )
        continue
      if (!new Mono(ix, an, st, null, EMPTYSET).authorized()) continue
      if (new Mono(ix, an, st, null, new Set([d])).authorized()) continue
      return d
    }
    return null
  }

  // An effective ban of P with `wipe` that still hides something of P's (`banWipes`). With `ts`:
  // one that hides a message P sent then.
  wipedBy(P: string, ts?: number): number | null {
    const fe = this.fe
    const ix = this.ix
    const rules = ix.ev[ix.genesis]?.c.rules
    for (const b of ix.banEv.get(P) ?? EMPTY) {
      if (!fe.inS(b) || !fe.isEffI(b) || ix.ev[b].c.wipe !== true) continue
      const kb = ix.k(b)
      const lifted = (ix.unbanEv.get(P) ?? EMPTY).some(
        u => fe.inS(u) && !fe.isVoidI(u) && ix.before(b, u) && cmp(ix.k(u), kb) >= 0
      )
      if (banWipes(rules, ix.ev[b], ts, lifted)) return b
    }
    return null
  }

  // A visible redaction of t positioned at or after t, by t's author, an owner, or a member with
  // Manage messages ranked above t's author in the redaction's admission state who is not timed
  // out then. A purge that names t counts the same way.
  redactedBy(t: ContentEv): ContentEv | null {
    for (const r of this.aimed.get(t.id) ?? []) {
      if (r.t === 'redact' && this.canRemove(t, r)) return r
    }
    for (const r of this.purgesOf(t)) if (this.names(r, t) && this.canRemove(t, r)) return r
    return null
  }

  private canRemove(t: ContentEv, r: ContentEv): boolean {
    if (!sameCh(t, r) || !this.after(t, r) || !this.visible(r)) return false
    if (r.a === t.a || this.ix.owners.has(r.a)) return true
    const F = this.stateOf(r).facts
    return mayDelete(F, r.a, chOf(r), timedOutAt(F, r)) && gt(rank(F, r.a), rank(F, t.a))
  }

  private canRemovePreview(t: ContentEv, r: ContentEv) {
    const F = this.stateOf(r).facts
    return (
      (r.a === t.a || (F.timeouts.get(r.a) ?? -Infinity) <= r.ts) &&
      canView(F, r.a, chOf(r)) &&
      this.canRemove(t, r)
    )
  }

  previewChoice(t: ContentEv): PreviewChoice | null {
    if (t.t !== 'msg') return null
    const choices: PreviewChoice[] = []
    for (const r of this.aimed.get(t.id) ?? []) {
      if ((r.t !== 'edit' && r.t !== 'unembed') || !sameCh(t, r)) continue
      const choice = previewChoice(r.id, r.ts, r.c)
      if (!choice) continue
      const allowed =
        r.t === 'edit'
          ? r.a === t.a && this.after(t, r) && this.visible(r)
          : choice.hidden && this.canRemovePreview(t, r)
      if (allowed) choices.push(choice)
    }
    return latestPreview(choices)
  }

  removedCards(t: ContentEv): string[] {
    if (t.t !== 'msg') return []
    const removed = new Set<string>()
    for (const r of this.aimed.get(t.id) ?? []) {
      if (r.t !== 'unembed') continue
      const key = removedCardKey(r.c)
      if (!key || !sameCh(t, r) || !this.canRemovePreview(t, r)) continue
      removed.add(key)
    }
    return [...removed].sort()
  }

  schedulesStage(m: ContentEv) {
    const ch = chOf(m)
    const f = this.stateOf(m).facts
    const room = f.channels.get(ch)
    if (
      room?.kind !== 'voice' ||
      room.gone ||
      !f.mem.has(m.a) ||
      (f.timeouts.get(m.a) ?? 0) > m.ts ||
      !canView(f, m.a, ch) ||
      !schedulesStage(f, m.a, ch)
    )
      return false
    if (f.owners.has(m.a)) return true
    const after = afterRoleDenies(
      this.ix,
      f,
      m.a,
      d => this.fe.inS(d) && this.fe.isEffI(d) && this.frontier(m, d)
    )
    return schedulesStage(after.facts, m.a, ch)
  }

  private forumActor(m: ContentEv): ForumActor {
    const ch = chOf(m)
    const f = this.stateOf(m).facts
    const send = f.mem.has(m.a) && canSend(f, m.a, ch) && (f.timeouts.get(m.a) ?? 0) <= m.ts
    const has = (facts: Parameters<typeof channelPerms>[0]) =>
      !!(permsQ(facts, m.a) & CHANNELS || channelPerms(facts, m.a, ch) & MESSAGES)
    let moderator = f.owners.has(m.a)
    if (!moderator && has(f)) {
      const after = afterRoleDenies(
        this.ix,
        f,
        m.a,
        d => this.fe.inS(d) && this.fe.isEffI(d) && this.frontier(m, d)
      )
      moderator = has(after.facts)
    }
    return { id: m.a, roles: [...(f.holds.get(m.a) ?? [])], send, moderator }
  }

  // Share the ordered state history across replies in one display batch. Keep it out of ACL
  // admission and the long-lived visibility memo: a body may disappear between requests.
  forumReader(bodiless: ReadonlySet<string>, me?: string) {
    const cache = new Map<string, ReturnType<typeof resolvePost>>()
    const f = this.S.facts
    const options = (m: ContentEv) => this.stateOf(m).facts.forums?.get(chOf(m)) ?? defaultForum
    const entry = (m: ContentEv) => ({
      id: m.id,
      ts: m.ts,
      actor: this.forumActor(m),
      options: options(m),
    })
    const held = (m: ContentEv) => !!m.c && !bodiless.has(m.id) && this.visible(m)
    return (m: ContentEv) => {
      if (!FORUMS_ENABLED || m.t !== 'msg' || !m.c || bodiless.has(m.id)) return
      const ch = chOf(m)
      if (f.channels.get(ch)?.kind !== 'forum') return
      const joined = f.setting?.history !== undefined && f.setting.history !== 'shared'
      const whole = !me || readsHistory(f, me, ch, joined)
      const visible = (item: ContentEv) =>
        sameCh(m, item) && held(item) && (whole || (!!me && this.inHistory(item, me)))
      const root = typeof m.c.thread === 'string' ? this.byId.get(m.c.thread) : m
      if (
        !root ||
        root.t !== 'msg' ||
        root.forum?.kind !== 'root' ||
        !visible(root) ||
        (me && (!canView(f, me, ch) || !visible(m))) ||
        this.stateOf(root).facts.channels.get(ch)?.kind !== 'forum'
      )
        return null
      const current = f.forums?.get(ch) ?? defaultForum
      const applicable = (t: ContentEv, op: ContentEv) =>
        target(op) === t.id &&
        visible(op) &&
        this.after(t, op) &&
        this.stateOf(op).facts.channels.get(ch)?.kind === 'forum'
      let resolved = cache.get(root.id)
      if (!resolved) {
        const operations: PostOp[] = []
        for (const op of this.aimed.get(root.id) ?? []) {
          const fields = op.forum
          if (
            !fields ||
            fields.kind === 'vote' ||
            fields.kind === 'root' ||
            fields.kind === 'reply' ||
            !applicable(root, op)
          )
            continue
          if (
            fields.kind === 'wedit' &&
            (root.forum.has.poll || switchesAt(this.stateOf(op).facts, ch).part('edits') === null)
          )
            continue
          operations.push({ ...entry(op), ...fields })
        }
        resolved = resolvePost({ ...entry(root), ...root.forum }, current, operations, id => {
          const r = this.byId.get(id)
          if (
            !r ||
            r.t !== 'msg' ||
            r.c?.thread !== root.id ||
            r.forum?.kind !== 'reply' ||
            !visible(r)
          )
            return null
          return { v: r.forum.v, actor: this.forumActor(r) }
        })
        cache.set(root.id, resolved)
      }
      if (resolved.post.held) return null
      if (
        m !== root &&
        (m.forum?.kind !== 'reply' ||
          !resolved.replyAllowed({ v: m.forum.v, actor: this.forumActor(m) }))
      )
        return null
      const votes: VoteOp[] = []
      for (const op of this.aimed.get(m.id) ?? []) {
        if (op.forum?.kind === 'vote' && applicable(m, op))
          votes.push({ ...entry(op), ...op.forum })
      }
      return {
        ...(m === root ? { post: resolved.post } : {}),
        votes: countVotes(m.a, current.votes, me, votes),
      }
    }
  }

  // Return authorized event IDs only. Their ballot choices and option text stay in storage.
  pollEffects(t: ContentEv): string[] {
    if (t.t !== 'msg' || t.c?.poll !== true) return []
    const ch = chOf(t)
    const out: string[] = []
    for (const e of this.aimed.get(t.id) ?? []) {
      if (e.t !== 'ballot' && e.t !== 'poll_state' && e.t !== 'poll_opt') continue
      if (!sameCh(t, e) || !this.after(t, e) || !this.visible(e)) continue
      const F = this.stateOf(e).facts
      if (!F.mem.has(e.a) || !canView(F, e.a, ch) || (F.timeouts.get(e.a) ?? 0) > e.ts) continue
      if (e.t === 'poll_state') {
        if (!(e.a === t.a && canSend(F, e.a, ch)) && !mayDelete(F, e.a, ch, timedOutAt(F, e)))
          continue
      } else if (!canSend(F, e.a, ch)) continue
      out.push(e.id)
    }
    return out
  }

  // The pin that decides whether t is pinned: the latest (ts, id) of the visible pins at or after
  // t by members with Manage messages in their admission state; t must be visible.
  pinOf(t: ContentEv): ContentEv | null {
    if (!this.visible(t)) return null
    let best: ContentEv | null = null
    for (const p of this.aimed.get(t.id) ?? []) {
      if (p.t !== 'pin' || !sameCh(t, p) || !this.after(t, p) || !this.visible(p)) continue
      if (!mayPin(this.stateOf(p).facts, p.a, chOf(p))) continue
      if (!best || later(p, best)) best = p
    }
    return best
  }
  pinned(t: ContentEv): boolean {
    return this.pinOf(t)?.c?.on === true
  }

  // Only top-level messages may be published. Each choice uses the policy at its own
  // signed position. Disabling automatic publication later leaves earlier publications intact.
  publication(t: ContentEv) {
    const ch = chOf(t)
    if (t.t !== 'msg' || !this.ix.anncEv.has(ch) || t.c?.thread || !this.visible(t)) return null
    const at = this.stateOf(t).facts
    const original = at.annc.get(ch)
    const auto =
      original?.on === true &&
      original.auto === true &&
      switchesAt(at, ch).part('follow_out') !== null
    const selected = publicationOf(
      t,
      this.aimed.get(t.id) ?? [],
      auto,
      (a, b) => this.after(a, b),
      mark => {
        const facts = this.stateOf(mark).facts
        return (
          this.visible(mark) &&
          (facts.timeouts.get(mark.a) ?? -Infinity) <= mark.ts &&
          facts.annc.get(ch)?.on === true &&
          switchesAt(facts, ch).part('follow_out') !== null &&
          canView(facts, mark.a, ch) &&
          mayPublish(
            mark.a === t.a,
            canSend(facts, mark.a, ch) && facts.intake.get(ch)?.members !== false,
            mayDelete(facts, mark.a, ch, timedOutAt(facts, mark))
          )
        )
      }
    )
    if (selected?.publishedAt != null && !selected.event) {
      const proof = this.stateOf(t).facts.followWrites.get('annc:' + ch)?.event
      if (typeof proof === 'string') selected.automatic = proof
    }
    return selected
  }

  // A message's latest text, descriptions and rich cards can come from different signed edits.
  // The text follows the switch when it was signed. Descriptions and cards keep their own rules.
  editsOf(t: ContentEv) {
    let body: ContentEv | null = null
    let alts: ContentEv | null = null
    let cards: ContentEv | null = null
    for (const e of this.aimed.get(t.id) ?? []) {
      if (
        e.t !== 'edit' ||
        e.a !== t.a ||
        previewHidden(e.c) !== undefined ||
        !sameCh(t, e) ||
        !this.after(t, e) ||
        !this.visible(e)
      )
        continue
      if (
        (!body || later(e, body)) &&
        switchesAt(this.stateOf(e).facts, chOf(e)).part('edits') !== null
      )
        body = e
      if (e.c?.alts && (!alts || later(e, alts))) alts = e
      if (e.c?.emb && (!cards || later(e, cards))) cards = e
    }
    return { body, alts, cards }
  }

  editOf(t: ContentEv): ContentEv | null {
    return this.editsOf(t).body
  }

  // The reactions on t that show: per (author, key), the latest visible one, if it is on.
  reactions(t: ContentEv): ContentEv[] {
    return this.reactionsAt(t.id, r => sameCh(t, r) && (t.t !== 'pin' || this.after(t, r)))
  }

  // System lines move with the setting. Reactions stay in the channel in which they
  // were signed. A member can't plant a reaction in advance of a join or a move.
  lineReactions(i: number): ContentEv[] {
    const id = this.ix.ids[i]
    if (!this.aimed.has(id)) return []
    const type = this.ix.ev[i].t
    const now = systemAt(this.S.facts)
    if (!now.ch || !systemLine(type, now)) return []
    return this.reactionsAt(id, r => {
      if (chOf(r) !== now.ch || !this.inC(r, i)) return false
      const at = systemAt(this.stateOf(r).facts)
      return at.ch === now.ch && !!systemLine(type, at)
    })
  }

  private reactionsAt(id: string, accepts: (r: ContentEv) => boolean): ContentEv[] {
    const best = new Map<string, ContentEv>()
    for (const r of this.aimed.get(id) ?? []) {
      if (r.t !== 'react' || typeof r.c?.key !== 'string' || !accepts(r) || !this.visible(r))
        continue
      const key = shownReaction(r.c) ? emojiKey(r.c.key) : r.c.key
      const k = `${r.a}\u0001${key}`
      const b = best.get(k)
      if (!b || later(r, b)) best.set(k, r)
    }
    return [...best.values()].filter(r => r.c?.on === true)
  }

  // A mention of everyone uses the author's permission and the channel's choice when signed.
  mentionsEveryone(m: ContentEv): boolean {
    if (m.c?.everyone !== true) return false
    const facts = this.stateOf(m).facts
    const ch = chOf(m)
    return (
      mayMentionEveryone(facts, m.a, ch) && switchesAt(facts, ch).part('mention_everyone') !== null
    )
  }

  groupRights(m: ContentEv): GroupRights | undefined {
    if (m.t !== 'msg' || !m.c || (m.c.here !== true && !m.c.roles)) return
    const facts = this.stateOf(m).facts
    const ch = chOf(m)
    const mass = mayMentionEveryone(facts, m.a, ch)
    const here =
      m.c.here === true && mass && switchesAt(facts, ch).part('mention_everyone') !== null
    const roles = signedRoles(m.c.roles).flatMap(id => {
      if (!facts.roles.has(id)) return []
      const meta = facts.roleMeta.get(id)
      const mentionable = meta?.ment === true
      if (!mass && !mentionable) return []
      const created = this.ix.roleCreate.get(id)
      const name = meta?.name ?? (created === undefined ? undefined : this.ix.ev[created].c.name)
      return [{ id, name: typeof name === 'string' ? name : 'Role', mentionable }]
    })
    return here || roles.length ? { here, roles } : undefined
  }

  // m belongs to X's history under `joined` if m is X's own or its position holds the live
  // join (or genesis) that starts X's current membership.
  inHistory(m: ContentEv, X: string): boolean {
    if (m.a === X) return true
    const fe = this.fe
    const ix = this.ix
    const rem = ix.remEv.get(X) ?? EMPTY
    for (const g of ix.memEv.get(X) ?? EMPTY) {
      if (!fe.inS(g) || fe.isVoidI(g)) continue
      if (!rem.every(r => !fe.inS(r) || !fe.isEffI(r) || ix.before(r, g))) continue
      if (this.inC(m, g)) return true
    }
    return false
  }

  // The held messages purge r names.
  purgedBy(r: ContentEv): ContentEv[] {
    const p = this.purges.get(r.id)
    if (!p) return []
    const out: ContentEv[] = []
    const pool = p.ids ? [...p.ids].map(id => this.byId.get(id)) : this.byId.values()
    for (const t of pool) if (t && t.t === 'msg' && sameCh(t, r) && this.names(r, t)) out.push(t)
    return out
  }

  byIdOf(id: string): ContentEv | undefined {
    return this.byId.get(id)
  }

  // ----- Storage -----

  // Why m goes from storage with its header: at or past its device's fork point, or past
  // the watermark of a revocation of its device in force.
  dropKind(m: ContentEv): 'fork' | 'revoked' | null {
    if (m.seq >= this.forkPoint(m.dev)) return 'fork'
    for (const { seen } of this.marks.get(m.dev) ?? []) if (m.seq > seen) return 'revoked'
    return null
  }

  // The held evidence pair against `dev` with the lowest fork point (ties: the lowest ids), from
  // its ACL events and its content: two events at one seq, two ACL events with one aprev, two
  // content events with one cprev, and a content event past an ACL event of the device that its
  // position does not hold (the lowest such above the highest it holds). `signed`: only events
  // signed by their identity (a proof's sides from rules 6): ACL events and seals.
  evidence(dev: string, signed = false): Evidence | null {
    let best: Evidence | null = null
    const take = (f: number, a: ProofHeader, b: ProofHeader) => {
      const [x, y] = a.id < b.id ? [a, b] : [b, a]
      if (
        !best ||
        f < best.f ||
        (f === best.f && (x.id < best.x.id || (x.id === best.x.id && y.id < best.y.id)))
      )
        best = { f, x, y }
    }
    const acl = this.aclOf(dev).filter(x => !signed || x.e.ikh !== undefined)
    const aclH = (x: { id: string; e: AclEv }): ProofHeader => {
      const h: ProofHeader = {
        id: x.id,
        a: x.e.relay ?? x.e.a,
        dev,
        seq: x.e.seq,
        L: 'a',
        ap: x.e.ap,
      }
      if (x.e.aprev !== undefined) h.aprev = x.e.aprev
      if (x.e.ikh !== undefined) h.ikh = x.e.ikh
      return h
    }
    const bySeq = new Map<number, ProofHeader>()
    const byPrev = new Map<string, ProofHeader>()
    for (const x of acl) {
      const h = aclH(x)
      const s = bySeq.get(h.seq)
      if (s) take(h.seq, s, h)
      else bySeq.set(h.seq, h)
      const k = h.aprev ?? ''
      const p = byPrev.get(k)
      if (p) take(Math.min(p.seq, h.seq), p, h)
      else byPrev.set(k, h)
    }
    const cSeq = new Map<number, ProofHeader>()
    const cPrev = new Map<string, ProofHeader>()
    for (const m of this.byDev.get(dev) ?? []) {
      if (signed && (m.t !== SEAL || m.ikh === undefined)) continue
      const h: ProofHeader = { id: m.id, a: m.a, dev, seq: m.seq, L: 'c', ap: m.ap }
      if (m.cprev !== undefined) h.cprev = m.cprev
      if (m.ikh !== undefined) h.ikh = m.ikh
      const a = bySeq.get(m.seq)
      if (a) take(m.seq, a, h)
      const s = cSeq.get(m.seq)
      if (s) take(m.seq, s, h)
      else cSeq.set(m.seq, h)
      const k = m.cprev ?? ''
      const p = cPrev.get(k)
      if (p) take(Math.min(p.seq, m.seq), p, h)
      else cPrev.set(k, h)
      let low = -1
      for (let j = acl.length - 1; j >= 0; j--) {
        const x = acl[j]
        if (x.e.seq >= m.seq) continue
        if (x.i >= 0 && this.inC(m, x.i)) break
        low = j
      }
      if (low >= 0) take(acl[low].e.seq, aclH(acl[low]), h)
    }
    return best
  }

  // The content of the evidence pair that defines Fc(dev) below the ACL fork point: kept with its
  // header when the rest past Fc goes.
  fcPair(dev: string): Set<string> {
    const out = new Set<string>()
    if (this.quantum()) {
      const fork = this.sealedOf(dev).fork
      const f = this.forkPoint(dev)
      if (fork && fork.at === f && f < (this.S.F.get(dev) ?? Infinity))
        for (const id of fork.pair) out.add(id)
      return out
    }
    const ev = this.evidence(dev)
    if (!ev || !(ev.f < (this.S.F.get(dev) ?? Infinity))) return out
    for (const h of [ev.x, ev.y]) if (h.L === 'c') out.add(h.id)
    return out
  }

  // A counted redaction of t by its own author, whatever else hides t.
  selfRedacted(t: ContentEv): boolean {
    const own = (r: ContentEv) => r.a === t.a && sameCh(t, r) && this.after(t, r) && this.visible(r)
    return (
      (this.aimed.get(t.id) ?? []).some(r => r.t === 'redact' && own(r)) ||
      this.purgesOf(t).some(r => this.names(r, t) && own(r))
    )
  }

  // Content that a removal, a ban that hides everything, a cut or a redaction may hide: by an
  // author with an effective removal, a wiping ban or a cut support, or targeted by a redaction.
  private hideMemo = new Map<string, boolean>()
  mayHide(m: ContentEv): boolean {
    if (this.aimed.get(m.id)?.some(r => r.t === 'redact' || r.t === 'purge')) return true
    if (m.t === 'msg' && this.ranged.has(chOf(m))) return true
    const key = `${m.a}\u0001${m.dev}`
    let h = this.hideMemo.get(key)
    if (h === undefined) {
      const fe = this.fe
      const ix = this.ix
      h = fe.againstMember(m.a).length > 0 || this.wipedBy(m.a) !== null
      for (const l of [ix.memEv.get(m.a), ix.unbanEv.get(m.a), ix.introEv.get(m.dev)])
        for (const x of l ?? EMPTY) if (fe.cutOrd[x] >= 0) h = true
      this.hideMemo.set(key, h)
    }
    return h
  }

  // The held content `mayHide` picks, to look at for purges.
  hideable(): ContentEv[] {
    const out: ContentEv[] = []
    for (const m of this.byId.values()) if (this.mayHide(m)) out.push(m)
    return out
  }

  // S2 and S3 of a moderator's redaction r of t: ACL events of others than r's and t's
  // authors that hold r acknowledge it (an ACL event holds content only by
  // naming it, `ack`, and must have r's whole position in its past), and no more senior deny
  // concurrent with that position takes away its authority.
  stableRedaction(r: ContentEv, t: ContentEv): boolean {
    if (!this.redactionWitnessed(r, t)) return false
    const ps = this.positionOf(r)!
    const after = (i: number) => ps.every(p => this.ix.has(i, p))
    const k = rank(this.stateOf(r).facts, r.a)
    const anchor = r.t === 'purge' ? this.anchor(r, true, t) : this.anchor(r, true)
    return uncontested(this.fe, anchor, k, i => !this.inC(r, i) && !after(i))
  }

  // S2 of a moderator's redaction r of t alone.
  redactionWitnessed(r: ContentEv, t: ContentEv): boolean {
    const ix = this.ix
    const ps = this.positionOf(r)
    if (!ps) return false
    const holds = (i: number) => {
      const ack = ix.ev[i].c.ack
      return Array.isArray(ack) && ack.includes(r.id) && ps.every(p => ix.has(i, p))
    }
    return witnessed(this.fe, Math.max(...ps) + 1, holds, [r.a, t.a])
  }

  private positionOf(m: ContentEv): number[] | null {
    const ps: number[] = []
    for (const p of m.ap) {
      const i = this.ix.at.get(p)
      if (i === undefined) return null
      ps.push(i)
    }
    return ps
  }
}

// The remover's watermark of device v: its `seen` entry; a self-deny without one covers
// its own device up to itself; otherwise -1.
export function seenFor(d: AclEv, v: string): number {
  const s = d.c.seen
  if (typeof s === 'object' && s !== null && typeof s[v] === 'number') return s[v]
  if ((d.t === 'leave' || (d.t === 'revoke' && d.c.to === d.a)) && d.dev === v) return d.seq
  return -1
}
