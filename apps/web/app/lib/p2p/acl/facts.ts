import { postTimer, validTimerSetting } from '../../message_timer'
import { FORUMS_ENABLED, type ForumOptions } from '../../forum/rules'
import { forumConfig } from '../chcfg'
import type { FollowStamp } from '../follow_records'
import { keptFollows, validFollow, validFollower } from '../follow_records'
import { keptHooks, validHook } from '../hooks'
import { keptOutHooks, validOutHook } from '../out_hooks'
import { keptFrames, validFrame } from '../room_frames'
import { keptGuestMods, validGuestMod } from '../guest_mod'
import { validVoiceLimit } from '../../voice_capacity'
import { readSwitches, switchMap } from '../../features/register'
import { addS, EMPTY, firstTrue, Ix, type BitW } from './reach'
import { LOCAL } from '../limits'
import { roomExtras, type RoomExtras } from '../../profile_fields'
import {
  changedParts,
  partOf,
  RESET_FIELDS,
  resetContentOk,
  resetFields,
  resetUntil,
  type ResetFact,
} from '../../profile_reset'
import {
  textOnlyRules,
  adminOfContent,
  adminRules,
  ADMIN_RANK,
  type AdminFact,
  ALL,
  BOT,
  changesProfile,
  cmp,
  EVERYONE,
  gt,
  INVITE,
  introduces,
  NEG,
  MENTION,
  permsQ,
  roleMetaOk,
  channelMetaOk,
  canView,
  managesFollows,
  managesHooks,
  hookManagerBits,
  followManagerBits,
  CHANNELS,
  managesAt,
  profileModeOk,
  profileResetOk,
  rank,
  resetBit,
  aboutOk,
  memberListOk,
  colorsOk,
  featuresOk,
  joinModeOk,
  joinsOk,
  filesOk,
  autoStateOk,
  automationManagerBits,
  visitorsOk,
  frameOk,
  guestModBits,
  guestModOk,
  KICK,
  TIMEOUT,
  rulesOf,
  SERVER,
  storeOk,
  timeoutEnd,
  timeoutEnds,
  timeouts as atRules,
  TOP,
  type AclContent,
  type AclEv,
  type Ctx,
  type Rank,
} from './rules'

// The state of a set of ACL events: facts derived from live grants and
// effective denies. Facts are computed per key from that key's event list (keyed lazy views),
// never by a pass over the set.

export interface Has<K> {
  has(k: K): boolean
}
export interface Get<K, V> {
  get(k: K): V | undefined
}
export interface RSet<K> extends Has<K>, Iterable<K> {
  readonly size: number
}
export interface RMap<K, V> extends Has<K>, Get<K, V>, Iterable<[K, V]> {
  readonly size: number
  keys(): Iterable<K>
  values(): Iterable<V>
}

export interface Pend {
  id: string
  a: string
  dev: string
  k: Rank
  code?: string
}
export interface CodeFact {
  id: string
  a: string
  dev: string
  k: Rank
}

// What authority, rank and protection read.
export interface FactsQ {
  // The rules version of the room's genesis.
  rules: number | undefined
  owners: ReadonlySet<string>
  mem: Has<string>
  ban: Has<string>
  effBanK: Get<string, readonly Rank[]>
  invited: Get<string, readonly Pend[]>
  roles: Has<string>
  pos: Get<string, number>
  bits: Get<string, number>
  holds: Get<string, Iterable<string>>
  devs: Get<string, Has<string>>
  revoked: Has<string>
  codeIssuer: Get<string, string>
  addsTo: Get<string, readonly Pend[]>
  consumed: Has<string>
  codeOk: Has<string>
  codeDead: Has<string>
  // When each member's timeout ends (ms), while one is in force.
  timeouts: Get<string, number>
  // The room's admins, in rooms whose rules have them.
  admins?: Get<string, AdminFact>
}

// The whole state, with the registers.
export interface Facts extends FactsQ {
  upgraded: readonly string[]
  mem: RSet<string>
  ban: RSet<string>
  effBanK: RMap<string, readonly Rank[]>
  invited: RMap<string, readonly Pend[]>
  pending: RMap<string, readonly Pend[]>
  roles: RSet<string>
  pos: RMap<string, number>
  bits: RMap<string, number>
  holds: RMap<string, ReadonlySet<string>>
  devs: RMap<string, ReadonlySet<string>>
  revoked: RSet<string>
  codes: RMap<string, CodeFact>
  codeIssuer: RMap<string, string>
  profile: RMap<string, AclContent>
  setting: AclContent | undefined
  channels: RMap<string, AclContent>
  overwrites: RMap<string, ReadonlyMap<string, AclContent>>
  // A role's name and color (`role_meta`, a cosmetic register).
  roleMeta: RMap<string, AclContent>
  // What members may set in their room profile (`profile_mode`, a display register).
  profileMode: AclContent | undefined
  // The resets that count for a member's room profile (`profile_reset`, a display register).
  profileReset: RMap<string, ResetFact>
  // The server's description and icon (`about`, a display register).
  about: AclContent | undefined
  // Who sees the member list (`member_list`, a display register).
  memberList: AclContent | undefined
  // The header's banner and name colors (`colors`, a display register).
  colors: AclContent | undefined
  // The room's feature choices (`features`, a display register).
  features: AclContent | undefined
  intake: RMap<string, AclContent>
  annc: RMap<string, AclContent>
  followWrites: RMap<string, FollowStamp>
  fol: RMap<string, AclContent>
  fwr: RMap<string, AclContent>
  // The room's incoming webhooks by id (`hook`, a display register).
  hooks: RMap<string, AclContent>
  // The room's outgoing webhooks by id (`hook_out`, a display register).
  hooksOut: RMap<string, AclContent>
  // The room's frames by id (`frame`, a display register).
  frames: RMap<string, AclContent>
  // The moderation of the room's guests by guest id (`guest_mod`, a display register).
  guestMods: RMap<string, AclContent>
  forums?: RMap<string, ForumOptions>
  channelFeatures: RMap<string, AclContent>
  // How people join (`join_mode`, a display register).
  joinMode: AclContent | undefined
  // Whether invites are paused (`joins`, a display register).
  joins: AclContent | undefined
  // How long the room keeps its files (`files`, a display register).
  files: AclContent | undefined
  // Whether the room's automations are paused (`auto_state`, a display register).
  autoState: AclContent | undefined
  // The bridges the room is published through and what visitors may do (`visitors`, a display
  // register).
  visitors: AclContent | undefined
  // Categories by id, the category of each channel and the separators of the channel list by
  // id (`category`, `chcat`, `chsep`, registers).
  categories: RMap<string, AclContent>
  chcats: RMap<string, AclContent>
  // Whether devices store the room's events sealed (`store`, a register read at display).
  store: AclContent | undefined
  // The `store` writes that count, for the lines that say who switched it.
  storeWrites: RSet<string>
  chseps: RMap<string, AclContent>
  addsTo: RMap<string, readonly Pend[]>
  consumed: RSet<string>
  codeOk: RSet<string>
  codeDead: RSet<string>
  timeouts: RMap<string, number>
  admins: RMap<string, AdminFact>
  from: string | undefined
}

// Index predicates of a recorded state over an index numbered like the evaluator's.
export interface StIdx {
  ix: Ix
  X(i: number): boolean
  void(i: number): boolean
  eff(i: number): boolean
  ep?: { key: object; eff(i: number): boolean }
}

export interface EvalResult {
  facts: Facts
  X: RSet<string>
  tail: RSet<string>
  cut: RMap<string, Rank>
  eff: RSet<string>
  void: RSet<string>
  F: ReadonlyMap<string, number>
  FI: ReadonlyMap<string, number>
  RF: RSet<string>
  PC: RSet<string>
  idx?: StIdx
  // cache.ts: the packed statuses of a recorded state, or the evaluation and length a head-path
  // snapshot reads.
  pk?: object
  src?: { fe: object; len: number }
}

// FI of identity `a` in epoch `epoch` ('' = genesis epoch).
export const fiOf = (FI: ReadonlyMap<string, number>, a: string, epoch: string) =>
  FI.size === 0 ? Infinity : (FI.get(`${a}|${epoch}`) ?? Infinity)

// Facts of recorded states read during one evaluation, kept until it ends (it reads each cause's
// and deny's admission state many times); outside an evaluation a bounded cache holds them.
let scope: Map<object, Facts> | null = null
export const factsInScope = (k: object, make: () => Facts): Facts => {
  if (!scope) return make()
  let f = scope.get(k)
  if (!f) scope.set(k, (f = make()))
  return f
}
export function inFactsScope<T>(f: () => T): T {
  const outer = scope !== null
  scope ??= new Map()
  try {
    return f()
  } finally {
    if (!outer) scope = null
  }
}

const NOBITS: ReadonlyMap<number, BitW> = new Map()
const NO_OWNERS: ReadonlySet<string> = new Set()

// Two exact computations of one value, each giving up (undefined) past a number of steps: the
// first, then the second, with budgets growing fourfold, so the cost is within a constant of the
// cheaper one's. Start-only (limits.ts START_ONLY).
const RACE_STEPS = LOCAL.acl.raceSteps
const RACE_GROWTH = LOCAL.acl.raceGrowth
function race<T>(a: (limit: number) => T | undefined, b: (limit: number) => T | undefined): T {
  for (let limit = RACE_STEPS; ; limit *= RACE_GROWTH) {
    const x = a(limit)
    if (x !== undefined) return x
    const y = b(limit)
    if (y !== undefined) return y
  }
}

// The maximal writes of a register among `live` and the winner: the most senior k(w), then the
// lowest id.
export function registerOf(
  ix: Ix,
  live: readonly number[]
): { win: number; maxes: number[] } | undefined {
  const maxes = live.filter(w => !live.some(w2 => w2 !== w && ix.before(w, w2)))
  let win = -1
  for (const w of maxes) {
    if (win < 0) {
      win = w
      continue
    }
    const c = cmp(ix.k(w), ix.k(win))
    if (c > 0 || (c === 0 && ix.ids[w] < ix.ids[win])) win = w
  }
  return win < 0 ? undefined : { win, maxes }
}

// The timeout of T in force, in rooms whose rules read timeouts: the winner of the register over
// the effective timeouts of T and the live writes that end one, unless it ends one.
export function timeoutWrite(
  ix: Ix,
  T: string,
  live: (x: number) => boolean,
  eff: (x: number) => boolean
): number | undefined {
  if (!atRules(ix.ev[ix.genesis]?.c.rules)) return undefined
  const r = registerOf(
    ix,
    (ix.timeoutEv.get(T) ?? EMPTY).filter(x => (ix.isD[x] ? eff(x) : live(x)))
  )
  return !r || timeoutEnds(ix.ev[r.win]) ? undefined : r.win
}

// T's admin, in rooms whose rules have admins: the winner of the register over the effective
// `admin` writes that take something and the live ones that give, while it gives T a mask and
// no effective removal of T came after it.
export function adminWrite(
  ix: Ix,
  T: string,
  live: (x: number) => boolean,
  eff: (x: number) => boolean
): AdminFact | undefined {
  const rules = ix.ev[ix.genesis]?.c.rules
  if (!adminRules(rules)) return undefined
  const r = registerOf(
    ix,
    (ix.adminEv.get(T) ?? EMPTY).filter(x => (ix.isD[x] ? eff(x) : live(x)))
  )
  if (!r) return undefined
  if ((ix.remEv.get(T) ?? EMPTY).some(d => eff(d) && !ix.before(d, r.win))) return undefined
  return adminOfContent(ix.ev[r.win].c, rulesOf(rules))
}

// Apply concurrent role removals once, for both ACL registers and content at its signed position.
export function afterRoleDenies(ix: Ix, St: Facts, author: string, conc: (d: number) => boolean) {
  const held = [...(St.holds.get(author) ?? [])]
  const lost = new Set<string>()
  const off = new Map<string, number>()
  const down = new Map<string, number>()
  for (const X of [...held, EVERYONE]) {
    for (const d of ix.roleNamed.get(X) ?? EMPTY) {
      if (!conc(d)) continue
      const de = ix.ev[d]
      if (de.t === 'role_del') lost.add(X)
      else if (de.t === 'role_bits' && !de.c.on) off.set(X, (off.get(X) ?? 0) | de.c.bit)
      else if (de.t === 'role_move' && ix.isD[d])
        down.set(X, Math.min(down.get(X) ?? Infinity, de.c.pos))
    }
    for (const d of ix.revokeEv.get(`${author}|${X}`) ?? EMPTY) if (conc(d)) lost.add(X)
  }
  const kept = held.filter(X => !lost.has(X))
  const after = (X: string) => (St.bits.get(X) ?? 0) & ~(off.get(X) ?? 0)
  let me: Rank = BOT
  for (const X of kept) {
    const r: Rank = [Math.min(St.pos.get(X) ?? -1, down.get(X) ?? Infinity), X]
    if (gt(r, me)) me = r
  }
  const admin = St.admins?.get(author)
  const keptAdmin =
    admin && !(ix.adminEv.get(author) ?? EMPTY).some(d => ix.isD[d] && conc(d)) ? admin : undefined
  const facts = {
    owners: NO_OWNERS,
    bits: { get: after },
    holds: { get: () => kept },
    admins: { get: () => keptAdmin },
    get channels() {
      return St.channels
    },
    get overwrites() {
      return St.overwrites
    },
    rules: St.rules,
  }
  return { facts, me: keptAdmin ? ADMIN_RANK : me, perms: permsQ(facts, author) }
}

// A view: (event set E, void set, effective denies) as predicates over event indices. Every fact
// is computed from its key's event list and memoized for the view's life.
export abstract class View {
  constructor(public ix: Ix) {}
  abstract inE(x: number): boolean
  // x ∈ void (only asked for x ∈ E)
  abstract isVoid(x: number): boolean
  // x ∈ eff (only asked for x ∈ E)
  abstract isEff(x: number): boolean
  // x ∈ X of the state this view belongs to (a rotation drops only devices a non-X event introduces)
  abstract isXv(x: number): boolean
  live(x: number) {
    return this.inE(x) && !this.isVoid(x)
  }
  effIn(x: number) {
    return this.inE(x) && this.isEff(x)
  }

  private _mBan?: Map<string, boolean>
  private get mBan(): Map<string, boolean> {
    return (this._mBan ??= new Map())
  }
  private _mMem?: Map<string, boolean>
  private get mMem(): Map<string, boolean> {
    return (this._mMem ??= new Map())
  }
  private _mRole?: Map<string, boolean>
  private get mRole(): Map<string, boolean> {
    return (this._mRole ??= new Map())
  }
  private _mBits?: Map<string, number | undefined>
  private get mBits(): Map<string, number | undefined> {
    return (this._mBits ??= new Map())
  }
  private _mPos?: Map<string, number | undefined>
  private get mPos(): Map<string, number | undefined> {
    return (this._mPos ??= new Map())
  }
  private _mHolds?: Map<string, Set<string>>
  private get mHolds(): Map<string, Set<string>> {
    return (this._mHolds ??= new Map())
  }
  private _mRevC?: Map<string, boolean>
  private get mRevC(): Map<string, boolean> {
    return (this._mRevC ??= new Map())
  }
  private _mDead?: Map<string, boolean>
  private get mDead(): Map<string, boolean> {
    return (this._mDead ??= new Map())
  }
  private _mCodeOk?: Map<string, boolean>
  private get mCodeOk(): Map<string, boolean> {
    return (this._mCodeOk ??= new Map())
  }
  private _mAdds?: Map<string, Pend[]>
  private get mAdds(): Map<string, Pend[]> {
    return (this._mAdds ??= new Map())
  }
  private _mCons?: Map<number, boolean>
  private get mCons(): Map<number, boolean> {
    return (this._mCons ??= new Map())
  }
  private _mInv?: Map<string, Pend[]>
  private get mInv(): Map<string, Pend[]> {
    return (this._mInv ??= new Map())
  }
  private _mRevoked?: Map<string, boolean>
  private get mRevoked(): Map<string, boolean> {
    return (this._mRevoked ??= new Map())
  }

  ban(T: string): boolean {
    let v = this.mBan.get(T)
    if (v === undefined) {
      v = false
      const ix = this.ix
      for (const b of ix.banEv.get(T) ?? EMPTY) {
        if (!this.effIn(b)) continue
        const kb = ix.k(b)
        const lifted = (ix.unbanEv.get(T) ?? EMPTY).some(
          u => this.live(u) && ix.before(b, u) && cmp(ix.k(u), kb) >= 0
        )
        if (!lifted) {
          v = true
          break
        }
      }
      this.mBan.set(T, v)
    }
    return v
  }
  effBanK(T: string): Rank[] | undefined {
    const l = this.ix.banEv.get(T)
    if (!l) return undefined
    const out: Rank[] = []
    for (const b of l) if (this.effIn(b)) out.push(this.ix.k(b))
    return out.length ? out : undefined
  }
  mem(T: string): boolean {
    let v = this.mMem.get(T)
    if (v === undefined) {
      v = false
      if (!this.ban(T)) {
        const ix = this.ix
        const rem = ix.remEv.get(T) ?? EMPTY
        for (const g of ix.memEv.get(T) ?? EMPTY) {
          if (!this.live(g)) continue
          if (rem.every(r => !this.effIn(r) || ix.before(r, g))) {
            v = true
            break
          }
        }
      }
      this.mMem.set(T, v)
    }
    return v
  }
  role(R: string): boolean {
    let v = this.mRole.get(R)
    if (v === undefined) {
      const rc = this.ix.roleCreate.get(R)
      v =
        rc !== undefined &&
        this.live(rc) &&
        !(this.ix.roleDel.get(R) ?? EMPTY).some(d => this.effIn(d))
      this.mRole.set(R, v)
    }
    return v
  }
  // Bit(R, ·): per bit, clear-wins; defined for everyone and live roles only.
  bits(R: string): number | undefined {
    if (this.mBits.has(R)) return this.mBits.get(R)
    let v: number | undefined
    if (R === EVERYONE || this.role(R)) {
      v = 0
      for (const [b, l] of this.ix.bitW.get(R) ?? NOBITS) if (this.bit(l)) v |= b
    }
    this.mBits.set(R, v)
    return v
  }
  // Bit(R, b): the bit holds iff a live setter has every effective clear in its past. Two
  // exact reads run step by step and the first to finish answers: per chain (a register
  // with chains that never see each other) and from the top with the coverage stop (a register
  // whose newest counted write covers the rest, though whole chains are void).
  private bit(l: BitW): boolean {
    return race(
      n => this.bitTop(l, n),
      n => this.bitChains(l, n)
    )
  }
  // Per chain: on each chain of its writes the latest live setter s and the latest effective
  // clear c in E (E's downset part is a prefix of the chain, found by one binary search; the
  // extra writes come after it); the bit holds iff some s has every c in its past.
  private bitChains(l: BitW, limit: number): boolean | undefined {
    const ix = this.ix
    const { runs, of } = ix.bitChains(l)
    const s = new Int32Array(runs.length).fill(-1)
    const c = new Int32Array(runs.length).fill(-1)
    const clear = (x: number) => ix.ev[x].t === 'role_bits' && !ix.ev[x].c.on
    for (let r = 0; r < runs.length; r++) {
      const run = runs[r]
      const p = firstTrue(0, run.length, j => !this.inD(run[j]))
      for (let k = p - 1; k >= 0 && (s[r] < 0 || c[r] < 0); k--) {
        const x = run[k]
        if (clear(x)) {
          if (c[r] < 0 && this.isEff(x)) c[r] = x
        } else if (s[r] < 0 && (x === ix.genesis || !this.isVoid(x))) s[r] = x
        if (--limit < 0) return undefined
      }
      if (p === 0 && run[0] === ix.genesis && s[r] < 0) s[r] = ix.genesis
    }
    for (const x of this.extraE()) {
      const r = of.get(x)
      if (r === undefined || this.inD(x)) continue
      if (clear(x)) {
        if (this.isEff(x) && x > c[r]) c[r] = x
      } else if (!this.isVoid(x) && x > s[r]) s[r] = x
    }
    for (let k = 0; k < runs.length; k++) {
      const sk = s[k]
      if (sk < 0) continue
      let all = true
      for (let r = 0; r < runs.length && all; r++) if (c[r] >= 0 && !ix.has(sk, c[r])) all = false
      if (all) return true
    }
    return false
  }
  // From the top down: before the newest effective clear, the live setters, stopping at a
  // covering one (the bit is set); from that clear on, the maximal effective clears, stopping at
  // a covering one; then the bit holds iff a collected setter has every collected clear in its
  // past. A covering write has every earlier write of (R, b) in its past.
  private bitTop(l: BitW, limit: number): boolean | undefined {
    const ix = this.ix
    const ws = l.w
    const cov = ix.bitCov(l)
    const hi = this.hiE()
    const sets: number[] = []
    const clrs: number[] = []
    let late = false
    let res: boolean | undefined
    let stop = false
    const visit = (x: number, k: number) => {
      const e = ix.ev[x]
      if (e.t === 'role_bits' && !e.c.on) {
        if (!this.effIn(x)) return
        if (!late) {
          late = true
          if (!sets.length) {
            res = false
            stop = true
            return
          }
        }
        let dom = false
        for (const y of clrs)
          if (ix.has(y, x)) {
            dom = true
            break
          }
        if (!dom) clrs.push(x)
        if (cov[k]) stop = true
      } else if (!late && (e.t === 'genesis' || this.live(x))) {
        sets.push(x)
        if (cov[k]) {
          res = true
          stop = true
        }
      }
    }
    const a = firstTrue(0, ws.length, j => ws[j] >= hi)
    if (a < ws.length) {
      const ex: number[] = []
      for (const x of this.extraE()) if (x >= hi) ex.push(x)
      ex.sort((p, q) => q - p)
      for (const x of ex) {
        const k = firstTrue(a, ws.length, j => ws[j] >= x)
        if (k < ws.length && ws[k] === x) visit(x, k)
        if (stop) break
      }
    }
    for (let k = a - 1; k >= 0 && !stop; k--) {
      visit(ws[k], k)
      if (--limit < 0 && !stop) return undefined
    }
    if (!stop && a === 0 && ws.length && ws[0] === ix.genesis) visit(ws[0], 0)
    if (res !== undefined) return res
    if (!late) return sets.length > 0
    return sets.some(x => clrs.every(c => ix.has(x, c)))
  }
  // A position write of R in this view: a live create, a live G move, an effective move.
  isPosWrite(x: number, R: string): boolean {
    const e = this.ix.ev[x]
    if (!this.inE(x)) return false
    if (e.t === 'role_create') return e.id === R && !this.isVoid(x)
    return this.isEff(x) || (!this.isVoid(x) && this.ix.rec[x].cls === 'G')
  }
  // E's downset part (every event's past in it); the rest of E is extraE().
  inD(x: number): boolean {
    return this.inE(x)
  }
  // E holds no event of its downset part at or above hiE().
  hiE(): number {
    return this.ix.n
  }
  extraE(): Iterable<number> {
    return EMPTY
  }
  // Pos(R): the best of the register's maximal counted writes. Raced as Bit is.
  pos(R: string): number | undefined {
    if (this.mPos.has(R)) return this.mPos.get(R)
    const ix = this.ix
    let v: number | undefined
    if (ix.posW.get(R)?.length) {
      const best = race(
        n => this.posTop(R, n),
        n => this.posChains(R, n)
      )
      v = best < 0 ? undefined : this.posAt(best)
    }
    this.mPos.set(R, v)
    return v
  }
  // Per chain: on each chain of R's position writes the latest one counted in this view;
  // the maximal of those are the register's maximal writes.
  private posChains(R: string, limit: number): number | undefined {
    const ix = this.ix
    const { runs, of } = ix.posChains(R)
    const m = new Int32Array(runs.length).fill(-1)
    for (let r = 0; r < runs.length; r++) {
      const run = runs[r]
      const p = firstTrue(0, run.length, j => !this.inD(run[j]))
      for (let k = p - 1; k >= 0; k--) {
        if (this.isPosWrite(run[k], R)) {
          m[r] = run[k]
          break
        }
        if (--limit < 0) return undefined
      }
    }
    for (const x of this.extraE()) {
      const r = of.get(x)
      if (r !== undefined && !this.inD(x) && x > m[r] && this.isPosWrite(x, R)) m[r] = x
    }
    let best = -1
    for (let r = 0; r < runs.length; r++) {
      const w = m[r]
      if (w < 0) continue
      let max = true
      for (let q = 0; q < runs.length && max; q++)
        if (q !== r && m[q] >= 0 && ix.has(m[q], w)) max = false
      if (max && (best < 0 || this.beats(w, best))) best = w
    }
    return best
  }
  // From the top down, stopping at the first maximal write that has every earlier write of R in
  // its past.
  private posTop(R: string, limit: number): number | undefined {
    const ix = this.ix
    const ws = ix.posW.get(R) ?? EMPTY
    const cov = ix.posCov(R)
    const hi = this.hiE()
    const maxes: number[] = []
    let best = -1
    const consider = (w: number) => {
      for (const m of maxes) if (ix.has(m, w)) return false
      maxes.push(w)
      if (best < 0 || this.beats(w, best)) best = w
      return true
    }
    const a = firstTrue(0, ws.length, j => ws[j] >= hi)
    let stop = false
    if (a < ws.length) {
      const ex: number[] = []
      for (const x of this.extraE()) if (x >= hi) ex.push(x)
      ex.sort((p, q) => q - p)
      for (const x of ex) {
        const k = firstTrue(a, ws.length, j => ws[j] >= x)
        if (k < ws.length && ws[k] === x && this.isPosWrite(x, R) && consider(x) && cov[k]) {
          stop = true
          break
        }
      }
    }
    for (let k = a - 1; k >= 0 && !stop; k--) {
      if (this.isPosWrite(ws[k], R) && consider(ws[k]) && cov[k]) stop = true
      if (--limit < 0 && !stop) return undefined
    }
    return best
  }
  posAt(x: number): number {
    return this.ix.ev[x].c.pos
  }
  private beats(w: number, w2: number) {
    const ix = this.ix
    const c = cmp(ix.k(w), ix.k(w2))
    if (c !== 0) return c > 0
    const p = this.posAt(w)
    const p2 = this.posAt(w2)
    return p < p2 || (p === p2 && ix.ids[w] < ix.ids[w2])
  }
  // Forgets Pos(R) (a probe changed the position of its extra write).
  resetPos(R: string) {
    this.mPos.delete(R)
  }
  holds(T: string): Set<string> {
    let v = this.mHolds.get(T)
    if (v === undefined) {
      v = new Set<string>()
      if (this.mem(T)) {
        const ix = this.ix
        const rem = ix.remEv.get(T) ?? EMPTY
        for (const R of ix.everHeld.get(T) ?? []) {
          if (!this.role(R)) continue
          const key = `${T}|${R}`
          const revs = ix.revokeEv.get(key) ?? EMPTY
          for (const g of ix.assignEv.get(key) ?? EMPTY) {
            if (!this.live(g)) continue
            if (
              revs.every(r => !this.effIn(r) || ix.before(r, g)) &&
              rem.every(r => !this.effIn(r) || ix.before(r, g))
            ) {
              v.add(R)
              break
            }
          }
        }
      }
      this.mHolds.set(T, v)
    }
    return v
  }
  perms(P: string): number {
    if (this.ix.owners.has(P)) return ALL
    if (this.adminOf(P)) return permsQ(this.facts(), P)
    let m = this.bits(EVERYONE) ?? 0
    for (const R of this.holds(P)) m |= this.bits(R) ?? 0
    return m
  }
  rankOf(R: string): Rank {
    return R === EVERYONE ? BOT : [this.pos(R) ?? -1, R]
  }
  rank(P: string): Rank {
    if (this.ix.owners.has(P)) return TOP
    if (!this.mem(P)) return NEG
    if (this.adminOf(P)) return ADMIN_RANK
    let r: Rank = BOT
    for (const R of this.holds(P)) {
      const q = this.rankOf(R)
      if (gt(q, r)) r = q
    }
    return r
  }
  codeIssuer(c: string): string | undefined {
    const x = this.ix.codeEv.get(c)
    return x !== undefined && this.inE(x) ? this.ix.ev[x].a : undefined
  }
  revokedC(c: string): boolean {
    let v = this.mRevC.get(c)
    if (v === undefined) {
      v = (this.ix.codeRev.get(c) ?? EMPTY).some(r => this.effIn(r))
      this.mRevC.set(c, v)
    }
    return v
  }
  codeDead(c: string): boolean {
    let v = this.mDead.get(c)
    if (v === undefined) {
      const x = this.ix.codeEv.get(c)
      v = x !== undefined && this.live(x) && this.ix.deathList(c).some(y => this.live(y))
      this.mDead.set(c, v)
    }
    return v
  }
  codeOk(c: string): boolean {
    let v = this.mCodeOk.get(c)
    if (v === undefined) {
      const x = this.ix.codeEv.get(c)
      v = false
      if (x !== undefined && this.live(x) && !this.revokedC(c)) {
        const iss = this.ix.ev[x].a
        v = this.mem(iss) && (this.perms(iss) & INVITE) !== 0
      }
      this.mCodeOk.set(c, v)
    }
    return v
  }
  hasCode(c: string): boolean {
    return this.codeOk(c) && !this.codeDead(c)
  }
  addsTo(T: string): Pend[] {
    let v = this.mAdds.get(T)
    if (v === undefined) {
      v = []
      const ix = this.ix
      const un = ix.uninvEv.get(T) ?? EMPTY
      for (const g of ix.addEv.get(T) ?? EMPTY) {
        if (!this.live(g)) continue
        if (!un.every(u => !this.effIn(u) || ix.before(u, g))) continue
        const e = ix.ev[g]
        v.push({ id: e.id, a: e.a, dev: e.dev, k: ix.k(g), code: e.c.code })
      }
      this.mAdds.set(T, v)
    }
    return v
  }
  // Add g (to T) is consumed: it passes the uninvite filter and a live join by T has it in its past.
  consumedIdx(g: number): boolean {
    let v = this.mCons.get(g)
    if (v === undefined) {
      const ix = this.ix
      const T = ix.ev[g].c.to
      v =
        this.addsTo(T).some(p => p.id === ix.ids[g]) &&
        (ix.joinEv.get(T) ?? EMPTY).some(j => this.live(j) && ix.before(g, j))
      this.mCons.set(g, v)
    }
    return v
  }
  invited(T: string): Pend[] {
    let v = this.mInv.get(T)
    if (v === undefined) {
      v = []
      for (const p of this.addsTo(T)) {
        if (this.consumedIdx(this.ix.at.get(p.id)!)) continue
        if (p.code !== undefined && !this.hasCode(p.code)) continue
        v.push(p)
      }
      this.mInv.set(T, v)
    }
    return v
  }
  // v ∈ revoked: an effective device_revoke of v, or an effective primary_rotate that drops v.
  revoked(v: string): boolean {
    let r = this.mRevoked.get(v)
    if (r === undefined) {
      const ix = this.ix
      r = (ix.devRevEv.get(v) ?? EMPTY).some(d => this.effIn(d))
      if (!r) {
        for (const x of ix.introEv.get(v) ?? EMPTY) {
          if (!this.inE(x) || this.isXv(x)) continue
          const xa = ix.ev[x].a
          for (const rr of ix.rotBy.get(xa) ?? EMPTY) {
            if (rr === x || !this.effIn(rr) || ix.before(rr, x)) continue
            const re = ix.ev[rr]
            if (introduces(re).includes(v)) continue
            r = true
            break
          }
          if (r) break
        }
      }
      this.mRevoked.set(v, r)
    }
    return r
  }
  devHas(a: string, v: string): boolean {
    return (
      (this.ix.introEv.get(v) ?? EMPTY).some(x => this.ix.ev[x].a === a && this.live(x)) &&
      !this.revoked(v)
    )
  }

  // The maximal live writes of a register and the winner: the most senior k(w), then the lowest id.
  register(ws: readonly number[]): { win: number; maxes: number[] } | undefined {
    return registerOf(
      this.ix,
      ws.filter(x => this.live(x))
    )
  }
  get rules(): number | undefined {
    return this.ix.ev[this.ix.genesis]?.c.rules
  }
  // When T's timeout in force ends (`timeoutWrite`).
  timeoutOf(T: string): number | undefined {
    const w = timeoutWrite(
      this.ix,
      T,
      x => this.live(x),
      x => this.effIn(x)
    )
    return w === undefined ? undefined : timeoutEnd(this.ix.ev[w])
  }
  // T's admin (`adminWrite`), while T is a member.
  adminOf(T: string): AdminFact | undefined {
    if (!this.mem(T)) return undefined
    return adminWrite(
      this.ix,
      T,
      x => this.live(x),
      x => this.effIn(x)
    )
  }
  // T's latest profile write. One whose author, in its own admission state, may not set a room
  // profile under the room's rules shows nothing set for the room: it reads as a write of no
  // membership.
  profileOf(T: string): AclContent | undefined {
    const ix = this.ix
    const r = this.register(ix.profileBy.get(T) ?? EMPTY)
    if (!r) return undefined
    const c = ix.ev[r.win].c
    if (changesProfile(ix.ev[ix.genesis]?.c.rules, ix.rec[r.win].local.facts, T)) return c
    const { in: _in, ...rest } = c
    return rest
  }
  setting(): AclContent | undefined {
    const r = this.register(this.ix.settingsEv)
    if (!r) return undefined
    const c = this.ix.ev[r.win].c
    const joined = (h: unknown) => h !== undefined && h !== 'shared'
    return r.maxes.some(x => joined(this.ix.ev[x].c.history)) ? { ...c, history: 'joined' } : c
  }
  // A separate register. Concurrent writes cannot turn off or lengthen a shorter
  // live timer, and a malformed extension field has no effect.
  private withTimer(c: AclContent, writes: readonly number[]): AclContent {
    const read = (x: number) => this.ix.ev[x].c.disappear_seconds
    const r = this.register(writes.filter(x => validTimerSetting(read(x))))
    const seconds = r && postTimer(0, r.maxes, read)
    if (seconds) return { ...c, disappear_seconds: seconds }
    if (c.disappear_seconds === undefined) return c
    const { disappear_seconds: _timer, ...rest } = c
    return rest
  }
  channel(id: string): AclContent | undefined {
    const writes = this.ix.channelEv.get(id) ?? EMPTY
    const r = this.register(writes)
    if (!r) return undefined
    const cs = r.maxes.map(x => this.ix.ev[x].c)
    const out: AclContent = { ...this.ix.ev[r.win].c }
    for (const f of ['restrict_view', 'restrict_send', 'gone', 'sensitive'])
      if (cs.some(c => c[f] === true)) out[f] = true
    if (textOnlyRules(this.ix.ev[this.ix.genesis]?.c.rules) && cs.some(c => c.text_only === true))
      out.text_only = true
    const slow = Math.max(
      0,
      ...cs.map(c => (Number.isSafeInteger(c.slow) ? (c.slow as number) : 0))
    )
    if (slow > 0) out.slow = slow
    delete out.userLimit
    if (out.kind === 'voice') {
      const limits = this.register(
        writes.filter(x => {
          const c = this.ix.ev[x].c
          return c.kind === 'voice' && validVoiceLimit(c.userLimit)
        })
      )
      if (limits) {
        // Concurrent limits keep the tighter positive one. A later explicit zero releases it.
        const positive = limits.maxes
          .map(x => this.ix.ev[x].c.userLimit as number)
          .filter(n => n > 0)
        if (positive.length) out.userLimit = Math.min(...positive)
      }
      delete out.disappear_seconds
      return out
    }
    return this.withTimer(
      out,
      writes.filter(x => this.ix.ev[x].c.kind !== 'voice')
    )
  }
  // RoleMeta(R): the register over the live writes whose Authority holds in their own
  // admission state and still holds after the effective denies concurrent with them that act on
  // their author's roles (a demoted moderator's concurrent rename doesn't count). Neither test
  // cuts anything: the writes are live or cut by the generic rule.
  roleMetaOf(R: string): AclContent | undefined {
    const ix = this.ix
    const ws = (ix.roleMetaEv.get(R) ?? EMPTY).filter(
      x => roleMetaOk(ix.ev[x], ix.rec[x].local.facts) && !this.roleMetaDenied(x)
    )
    const r = this.register(ws)
    if (!r) return
    const meta = this.withTimer(ix.ev[r.win].c, ws)
    const mentions = ws.filter(x => {
      const e = ix.ev[x]
      if (typeof e.c.ment !== 'boolean') return false
      // Turning this on lets other members ping the role. Someone who may only edit
      // its appearance can preserve or turn off that grant.
      return (
        !e.c.ment ||
        ((permsQ(ix.rec[x].local.facts, e.a) & MENTION) !== 0 && !this.metaDenied(x, MENTION))
      )
    })
    const grant = this.register(mentions)
    const ment = grant && ix.ev[grant.win].c.ment === true
    if (meta.ment === ment) return meta
    return { ...meta, ment }
  }
  // ProfileMode: the register over the live `profile_mode` writes whose Authority holds in
  // their own admission state and after the denies concurrent with them, as for RoleMeta.
  profileModeOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.profileModeEv.filter(
      x => profileModeOk(ix.ev[x], ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
    )
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }
  // About: the register over the live `about` writes whose Authority holds in their own
  // admission state and after the denies concurrent with them, as for RoleMeta.
  aboutOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.aboutEv.filter(
      x => aboutOk(ix.ev[x], ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
    )
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }
  // MemberList: the register over the live `member_list` writes whose Authority holds in their
  // own admission state and after the denies concurrent with them, as for RoleMeta.
  memberListOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.memberListEv.filter(
      x => memberListOk(ix.ev[x], ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
    )
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }
  // Colors: the register over the live `colors` writes whose Authority holds in their own
  // admission state and after the denies concurrent with them, as for RoleMeta.
  colorsOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.colorsEv.filter(
      x => colorsOk(ix.ev[x], ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
    )
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }
  // JoinMode: the register over the live `join_mode` writes whose Authority holds in their own
  // admission state and after the denies concurrent with them, as for RoleMeta.
  joinModeOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.joinModeEv.filter(
      x => joinModeOk(ix.ev[x], ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
    )
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }
  // Joins: the register over the live `joins` writes whose Authority holds in their own
  // admission state and after the denies concurrent with them, as for RoleMeta.
  joinsOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.joinsEv.filter(
      x => joinsOk(ix.ev[x], ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
    )
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }

  // Files: the register over the live `files` writes whose Authority holds in their own
  // admission state and after the denies concurrent with them, as for RoleMeta.
  filesOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.filesEv.filter(
      x => filesOk(ix.ev[x], ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
    )
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }

  // AutoState: the register over the live `auto_state` writes whose Authority holds in their own
  // admission state and after the denies concurrent with them, as for RoleMeta.
  autoStateOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.autoStateEv.filter(x => {
      const facts = ix.rec[x].local.facts
      return autoStateOk(ix.ev[x], facts) && !this.metaDenied(x, automationManagerBits(facts.rules))
    })
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }
  // Visitors: the register over the live `visitors` writes whose Authority holds in their own
  // admission state and after the denies concurrent with them, as for RoleMeta.
  visitorsOf(): AclContent | undefined {
    const ix = this.ix
    const ws = ix.visitorsEv.filter(
      x => visitorsOk(ix.ev[x], ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
    )
    const r = this.register(ws)
    return r && ix.ev[r.win].c
  }
  forumOf(ch: string): ForumOptions | undefined {
    const ix = this.ix
    if (!FORUMS_ENABLED || !ix.forumConfigEv.has(ch) || this.channel(ch)?.kind !== 'forum')
      return undefined
    const writes = []
    for (const index of ix.forumConfigEv.get(ch) ?? []) {
      if (!this.live(index)) continue
      const { a, c, dev, seq } = ix.ev[index]
      const facts = ix.rec[index].local.facts
      if (!facts.mem.has(a) || !(permsQ(facts, a) & CHANNELS) || this.metaDenied(index, CHANNELS))
        continue
      writes.push({ index, author: a, device: dev, seq, content: c })
    }
    return forumConfig(ch, writes, rows => this.register(rows)?.win)
  }
  // Features: the register over the live `features` writes that are well formed and whose
  // Authority holds in their own admission state and after the denies concurrent with them, as
  // for RoleMeta. Concurrent latest writes are read together, `false` winning per key.
  featuresOf(ch?: string): AclContent | undefined {
    const ix = this.ix
    const events = ch === undefined ? ix.featuresEv : (ix.channelFeaturesEv.get(ch) ?? [])
    const authority = ch === undefined ? featuresOk : channelMetaOk
    const right = ch === undefined ? SERVER : CHANNELS
    const ws = events.filter(
      x =>
        switchMap(ix.ev[x].c) !== null &&
        authority(ix.ev[x], ix.rec[x].local.facts) &&
        !this.metaDenied(x, right)
    )
    return readSwitches(
      ws,
      n => ix.ev[n].c,
      rows => this.register(rows)
    )
  }
  // ProfileReset(T): the live `profile_reset` writes naming T whose Authority holds in their
  // own admission state and after the denies concurrent with them, as for RoleMeta, and that
  // came after the join T's membership started with (a reset ends with the membership). Each
  // clears the parts it lists of T's latest profile write that carries them, unless that write
  // came after it. The latest that carries a lock end sets the lock, which readers hold against
  // their own clock: while it runs, the parts it lists don't show, and neither does a part of
  // T's profile write that differs from T's latest write before the lock.
  profileResetOf(T: string): ResetFact | undefined {
    const ix = this.ix
    const all = ix.profileResetEv.get(T)
    if (!all || !this.mem(T)) return undefined
    const bit = resetBit(ix.ev[ix.genesis]?.c.rules)
    const rem = ix.remEv.get(T) ?? EMPTY
    const joins = (ix.memEv.get(T) ?? EMPTY).filter(
      g => this.live(g) && rem.every(r => !this.effIn(r) || ix.before(r, g))
    )
    const rs = all.filter(x => {
      const St = ix.rec[x].local.facts
      return (
        this.live(x) &&
        resetContentOk(ix.ev[x].c) &&
        profileResetOk(ix.ev[x], St, bit) &&
        !this.metaDenied(x, bit, rank(St, T)) &&
        joins.some(g => ix.before(g, x))
      )
    })
    const last = this.register(rs)
    if (!last) return undefined
    const ws = ix.profileBy.get(T) ?? EMPTY
    const read = new Map<number, RoomExtras>()
    const extras = (x: number) => {
      let e = read.get(x)
      if (!e) read.set(x, (e = roomExtras(ix.ev[x].c)))
      return e
    }
    const listed = (x: number) => resetFields(ix.ev[x].c.fields) ?? []
    const hide = RESET_FIELDS.filter(f => {
      const w = this.register(ws.filter(x => partOf(extras(x), f) !== undefined))?.win
      return w !== undefined && rs.some(x => !ix.before(x, w) && listed(x).includes(f))
    })
    const out: ResetFact = { last: ix.ids[last.win], hide }
    const lock = this.register(rs.filter(x => resetUntil(ix.ev[x].c.until) !== null))
    const until = lock && resetUntil(ix.ev[lock.win].c.until)
    if (lock && until) {
      const w = this.register(ws)?.win
      const p = this.register(ws.filter(x => ix.before(x, lock.win)))?.win
      const then =
        p !== undefined && w !== undefined && ix.ev[p].c.in === ix.ev[w].c.in ? extras(p) : {}
      const since = w === undefined ? [] : changedParts(extras(w), then)
      const fields = listed(lock.win)
      out.lock = {
        until,
        fields: RESET_FIELDS.filter(f => fields.includes(f) || since.includes(f)),
      }
    }
    return out
  }
  // Category(id) and ChCat(ch) (`category`, `chcat`): the same register, whose Authority is
  // Manage channels; a write whose author loses it to a concurrent deny doesn't count. As for
  // channels, a category deleted by one of the concurrent latest writes stays deleted. An id that
  // names a channel, now or before, is never a category: overwrites on it are the channel's.
  categoryOf(id: string): AclContent | undefined {
    if (this.ix.channelEv.has(id)) return undefined
    const r = this.channelMeta(this.ix.categoryEv.get(id))
    if (!r) return undefined
    const c = this.ix.ev[r.win].c
    return r.maxes.some(x => this.ix.ev[x].c.gone === true) ? { ...c, gone: true } : c
  }
  intakeOf(ch: string): AclContent | undefined {
    return this.channelRegister(this.ix.intakeEv.get(ch))?.c
  }
  anncOf(ch: string): AclContent | undefined {
    return this.channelRegister(this.ix.anncEv.get(ch))?.c
  }
  // A follow id names one original source. A destination manager can move the follow
  // or take ownership. Only its original writer or a channel manager can remove a
  // source-side entry. A signed removal closes this id.
  private followWrite(xs: readonly number[], source: boolean) {
    const ix = this.ix
    const valid: number[] = []
    const byTime = (a: number, b: number) =>
      ix.ev[a].ts - ix.ev[b].ts || (ix.ids[a] < ix.ids[b] ? -1 : ix.ids[a] === ix.ids[b] ? 0 : 1)
    for (const x of xs) {
      if (!this.live(x)) continue
      const e = ix.ev[x],
        c = e.c,
        facts = ix.rec[x].local.facts
      if (
        typeof c.ch !== 'string' ||
        !(source ? validFollower(c) : validFollow(c)) ||
        !facts.mem.has(e.a)
      )
        continue
      const ch = facts.channels.get(c.ch)
      if (!ch || ch.gone || (ch.kind !== undefined && ch.kind !== 'text')) continue
      const previous = valid
        .filter(i => ix.before(i, x))
        .sort(byTime)
        .at(-1)
      const prior = previous === undefined ? undefined : ix.ev[previous]
      if (prior?.c.gone || (c.gone && (!prior || c.ch !== prior.c.ch))) continue
      if (source) {
        const manager = (permsQ(facts, e.a) & CHANNELS) !== 0 && !this.metaDenied(x, CHANNELS)
        const mine = !prior || (prior.a === e.a && prior.c.ch === c.ch)
        if (!(mine && canView(facts, e.a, c.ch)) && !(c.gone && manager)) continue
      } else {
        if (!managesFollows(facts, e.a) || this.metaDenied(x, followManagerBits())) continue
        if (!c.gone && c.keeper !== e.a && c.keeper !== prior?.c.keeper) continue
        if (!c.gone && prior && (c.src !== prior.c.src || c.sch !== prior.c.sch)) continue
      }
      valid.push(x)
    }
    const cs = this.register(valid)?.maxes
    if (!cs?.length) return
    const gone = cs.filter(i => ix.ev[i].c.gone)
    const latest = (gone.length ? gone : cs).toSorted(byTime).at(-1)!
    return ix.ev[latest]
  }
  follows(source: boolean): ReadonlyMap<string, AclContent> {
    const writes = []
    for (const xs of (source ? this.ix.fwrEv : this.ix.folEv).values()) {
      const write = this.followWrite(xs, source)
      const ch = write?.c.ch
      if (write && !write.c.gone && typeof ch === 'string') {
        const channel = this.channel(ch)
        if (channel && !channel.gone) writes.push(write)
      }
    }
    return keptFollows(writes, source ? 'source' : 'destination', ch => this.intakeOf(ch)?.max)
  }
  // Hooks: one register per webhook id over the live `hook` writes that are well formed, name a
  // text channel and a member as keeper, and whose Authority (an owner, or who manages webhooks
  // under the room's rules) holds in their own admission state and after the denies concurrent
  // with them. A signed removal closes the id.
  private hookWrite(xs: readonly number[], outgoing = false) {
    const ix = this.ix
    const valid: number[] = []
    const byTime = (a: number, b: number) =>
      ix.ev[a].ts - ix.ev[b].ts || (ix.ids[a] < ix.ids[b] ? -1 : ix.ids[a] === ix.ids[b] ? 0 : 1)
    for (const x of xs) {
      if (!this.live(x)) continue
      const e = ix.ev[x],
        c = e.c,
        facts = ix.rec[x].local.facts
      if (!facts.mem.has(e.a)) continue
      if (outgoing) {
        if (!validOutHook(c)) continue
      } else {
        if (typeof c.ch !== 'string' || !validHook(c)) continue
        const ch = facts.channels.get(c.ch)
        if (!ch || ch.gone || (ch.kind !== undefined && ch.kind !== 'text')) continue
      }
      if (!managesHooks(facts, e.a) || this.metaDenied(x, hookManagerBits(facts.rules))) continue
      const previous = valid
        .filter(i => ix.before(i, x))
        .sort(byTime)
        .at(-1)
      if (previous !== undefined && ix.ev[previous].c.gone) continue
      if (!c.gone && (typeof c.keeper !== 'string' || !facts.mem.has(c.keeper))) continue
      valid.push(x)
    }
    const cs = this.register(valid)?.maxes
    if (!cs?.length) return
    const gone = cs.filter(i => ix.ev[i].c.gone)
    const latest = (gone.length ? gone : cs).toSorted(byTime).at(-1)!
    return ix.ev[latest]
  }
  hooksOf(): ReadonlyMap<string, AclContent> {
    const writes = []
    for (const xs of this.ix.hookEv.values()) {
      const write = this.hookWrite(xs)
      const ch = write?.c.ch
      if (write && !write.c.gone && typeof ch === 'string') {
        const channel = this.channel(ch)
        if (channel && !channel.gone) writes.push(write)
      }
    }
    return keptHooks(writes)
  }
  // Outgoing hooks: the same register rule over the `hook_out` writes, which name no channel.
  outHooksOf(): ReadonlyMap<string, AclContent> {
    const writes = []
    for (const xs of this.ix.hookOutEv.values()) {
      const write = this.hookWrite(xs, true)
      if (write && !write.c.gone) writes.push(write)
    }
    return keptOutHooks(writes)
  }
  // Frames: one register per frame id over the live `frame` writes that are well formed and
  // whose Authority (an owner, or Manage server) holds in their own admission state and after
  // the denies concurrent with them, as for RoleMeta. A frame whose latest write removes it, or
  // whose channel is gone, is none.
  framesOf(): ReadonlyMap<string, AclContent> {
    const ix = this.ix
    const writes = []
    for (const xs of ix.frameEv.values()) {
      const ws = xs.filter(
        x =>
          validFrame(ix.ev[x].c) &&
          frameOk(ix.ev[x], ix.rec[x].local.facts) &&
          !this.metaDenied(x, SERVER)
      )
      const r = this.register(ws)
      const write = r && ix.ev[r.win]
      const ch = write?.c.ch
      if (!write || write.c.gone || typeof ch !== 'string') continue
      const channel = this.channel(ch)
      if (channel && !channel.gone) writes.push(write)
    }
    return keptFrames(writes)
  }
  // Guest moderation: one register per guest id over the live `guest_mod` writes that are well
  // formed and whose Authority (an owner, Timeout members or Kick) holds in their own admission
  // state and after the denies concurrent with them. A pause or mute counts only from a write
  // whose author held Timeout members, a voice ban only from one whose author held Kick.
  guestModsOf(): ReadonlyMap<string, AclContent> {
    const ix = this.ix
    const writes = []
    for (const xs of ix.guestModEv.values()) {
      const ws = xs.filter(
        x =>
          validGuestMod(ix.ev[x].c) &&
          guestModOk(ix.ev[x], ix.rec[x].local.facts) &&
          !this.metaDenied(x, TIMEOUT | KICK)
      )
      const r = this.register(ws)
      if (!r) continue
      const write = ix.ev[r.win]
      const held = guestModBits(write, ix.rec[r.win].local.facts)
      const { chat_until, muted_until, voice_until, ...rest } = write.c
      const times = {
        ...(held & TIMEOUT ? { chat_until, muted_until } : {}),
        ...(held & KICK ? { voice_until } : {}),
      }
      writes.push({
        id: write.id,
        ts: write.ts,
        c: {
          ...rest,
          ...Object.fromEntries(Object.entries(times).filter(([, v]) => v !== undefined)),
        } as AclContent,
      })
    }
    return keptGuestMods(writes)
  }
  // The source proof and the subscription's starting point have to name the very write
  // that the evaluator selected. Raw event fields never supply these stamps.
  followStamps(): ReadonlyMap<string, FollowStamp> {
    const stamps = new Map<string, FollowStamp>()
    const note = (key: string, w: AclEv | undefined) => {
      if (w) stamps.set(key, { event: w.id, at: w.ts, gone: w.c.gone === true })
    }
    for (const [id, rows] of this.ix.folEv) note('fol:' + id, this.followWrite(rows, false))
    for (const [id, rows] of this.ix.fwrEv) note('fwr:' + id, this.followWrite(rows, true))
    for (const [ch, rows] of this.ix.anncEv) note('annc:' + ch, this.channelRegister(rows))
    return stamps
  }
  private channelRegister(events: readonly number[] | undefined): AclEv | undefined {
    const r = this.channelMeta(events)
    if (!r) return undefined
    // Concurrent writes to the same channel use the timestamp and event id.
    const winner = r.maxes.reduce((win, x) => {
      const a = this.ix.ev[win]
      const b = this.ix.ev[x]
      return b.ts > a.ts || (b.ts === a.ts && b.id > a.id) ? x : win
    })
    const e = this.ix.ev[winner]
    return e.c.gone === true ? undefined : e
  }
  chcatOf(ch: string): AclContent | undefined {
    const r = this.channelMeta(this.ix.chcatEv.get(ch))
    return r && this.ix.ev[r.win].c
  }
  // ChSep(id) (`chsep`): the same register; a separator deleted by one of the concurrent latest
  // writes stays deleted.
  chsepOf(id: string): AclContent | undefined {
    const r = this.channelMeta(this.ix.chsepEv.get(id))
    if (!r) return undefined
    const c = this.ix.ev[r.win].c
    return r.maxes.some(x => this.ix.ev[x].c.gone === true) ? { ...c, gone: true } : c
  }
  private channelMeta(xs: readonly number[] | undefined) {
    const ix = this.ix
    const ws = (xs ?? EMPTY).filter(x => {
      if (!channelMetaOk(ix.ev[x], ix.rec[x].local.facts)) return false
      const held = this.heldAfterDenies(x)
      return held === null || (held.perms & CHANNELS) !== 0
    })
    return this.register(ws)
  }
  // Whether the denies concurrent with the write `w` take from its author what its Authority
  // needs: the permission `bit`, and a rank above `over` when one is given.
  private metaDenied(w: number, bit: number, over?: Rank): boolean {
    const held = this.heldAfterDenies(w)
    return held !== null && ((held.perms & bit) === 0 || (over !== undefined && !gt(held.me, over)))
  }
  // Whether the denies concurrent with the role_meta write `w` take from its author the
  // management of its role.
  private roleMetaDenied(w: number): boolean {
    const held = this.heldAfterDenies(w)
    const ix = this.ix
    const e = ix.ev[w]
    const St = ix.rec[w].local.facts
    return (
      held !== null &&
      !managesAt(
        held.perms,
        held.me,
        [St.pos.get(e.c.role) ?? -1, e.c.role],
        rulesOf(ix.ev[ix.genesis]?.c.rules)
      )
    )
  }
  // What the author of `w` holds in St(w) after the effective denies concurrent with `w` that act
  // on their roles: their permissions and rank. Null for an owner.
  private heldAfterDenies(w: number): { perms: number; me: Rank } | null {
    const ix = this.ix
    const e = ix.ev[w]
    const St = ix.rec[w].local.facts
    if (St.owners.has(e.a)) return null
    const conc = (d: number) => this.effIn(d) && !ix.before(d, w) && !ix.before(w, d)
    return afterRoleDenies(ix, St, e.a, conc)
  }
  // Store: the register over the live `store` writes whose Authority holds in their own admission
  // state (an owner, or a member with Manage server) and still holds after the effective denies
  // concurrent with them. Like RoleMeta, neither test cuts anything.
  storeOf(): AclContent | undefined {
    const r = this.register(this.ix.storeEv.filter(x => this.storeCounts(x)))
    return r && this.ix.ev[r.win].c
  }
  storeWrites(): RSet<string> {
    return new Set(this.ix.storeEv.filter(x => this.storeCounts(x)).map(x => this.ix.ids[x]))
  }
  private storeCounts(x: number): boolean {
    return storeOk(this.ix.ev[x], this.ix.rec[x].local.facts) && !this.metaDenied(x, SERVER)
  }
  overwrite(ch: string, subj: string): AclContent | undefined {
    const r = this.register(this.ix.chpermEv.get(`${ch}|${subj}`) ?? EMPTY)
    if (!r) return undefined
    let deny = 0
    for (const x of r.maxes) deny |= this.ix.ev[x].c.deny ?? 0
    return { ...this.ix.ev[r.win].c, deny }
  }

  // The overwrites of `subj` in this view, each with its channel.
  overwritesOf(subj: string): [string, AclContent][] {
    return (this.ix.chpermSubj.get(subj) ?? []).flatMap((ch): [string, AclContent][] => {
      const o = this.overwrite(ch, subj)
      return o ? [[ch, o]] : []
    })
  }

  private lf?: FactsQ
  // This view through the FactsQ interface (what authority, rank and protection read).
  facts(): FactsQ {
    if (this.lf) return this.lf
    const lf: FactsQ = {
      rules: this.rules,
      owners: this.ix.owners,
      mem: { has: T => this.mem(T) },
      ban: { has: T => this.ban(T) },
      effBanK: { get: T => this.effBanK(T) },
      invited: {
        get: T => {
          const l = this.invited(T)
          return l.length ? l : undefined
        },
      },
      roles: { has: R => this.role(R) },
      pos: { get: R => this.pos(R) },
      bits: { get: R => this.bits(R) },
      holds: {
        get: T => {
          const s = this.holds(T)
          return s.size ? s : undefined
        },
      },
      devs: { get: a => ({ has: v => this.devHas(a, v) }) },
      revoked: { has: v => this.revoked(v) },
      codeIssuer: { get: c => this.codeIssuer(c) },
      addsTo: {
        get: T => {
          const l = this.addsTo(T)
          return l.length ? l : undefined
        },
      },
      consumed: {
        has: g => {
          const i = this.ix.at.get(g)
          return i !== undefined && this.consumedIdx(i)
        },
      },
      codeOk: { has: c => this.codeOk(c) },
      codeDead: { has: c => this.codeDead(c) },
      timeouts: { get: T => this.timeoutOf(T) },
      admins: { get: T => this.adminOf(T) },
    }
    return (this.lf = lf)
  }
}

// The whole state of a view as a Facts object, key by key.
export function fullFacts(V: View): Facts {
  const ix = V.ix
  const mem = new Set<string>()
  const ban = new Set<string>()
  const effBanK = new Map<string, Rank[]>()
  for (const T of ix.memEv.keys()) if (V.mem(T)) mem.add(T)
  for (const T of ix.banEv.keys()) {
    if (V.ban(T)) ban.add(T)
    const ks = V.effBanK(T)
    if (ks) effBanK.set(T, ks)
  }
  const roles = new Set<string>()
  for (const R of ix.roleCreate.keys()) if (V.role(R)) roles.add(R)
  const pos = new Map<string, number>()
  for (const R of ix.posW.keys()) {
    const p = V.pos(R)
    if (p !== undefined) pos.set(R, p)
  }
  const bits = new Map<string, number>()
  bits.set(EVERYONE, V.bits(EVERYONE) ?? 0)
  for (const R of roles) bits.set(R, V.bits(R) ?? 0)
  const holds = new Map<string, Set<string>>()
  for (const T of ix.everHeld.keys()) {
    const h = V.holds(T)
    if (h.size) holds.set(T, new Set(h))
  }
  const revoked = new Set<string>()
  for (const v of new Set([...ix.devRevEv.keys(), ...ix.introEv.keys()]))
    if (V.revoked(v)) revoked.add(v)
  const devs = new Map<string, Set<string>>()
  for (const [v, xs] of ix.introEv) {
    if (revoked.has(v)) continue
    for (const x of xs) if (V.live(x)) addS(devs, ix.ev[x].a, v)
  }
  const codes = new Map<string, CodeFact>()
  const codeIssuer = new Map<string, string>()
  const codeOk = new Set<string>()
  const codeDead = new Set<string>()
  for (const [c, x] of ix.codeEv) {
    if (!V.inE(x)) continue
    codeIssuer.set(c, ix.ev[x].a)
    if (V.codeDead(c)) codeDead.add(c)
    if (V.codeOk(c)) {
      codeOk.add(c)
      if (!V.codeDead(c)) codes.set(c, { id: c, a: ix.ev[x].a, dev: ix.ev[x].dev, k: ix.k(x) })
    }
  }
  const invited = new Map<string, Pend[]>()
  const pending = new Map<string, Pend[]>()
  const addsTo = new Map<string, Pend[]>()
  const consumed = new Set<string>()
  for (const T of ix.addEv.keys()) {
    const at = V.addsTo(T)
    if (at.length) addsTo.set(T, at)
    for (const p of at) if (V.consumedIdx(ix.at.get(p.id)!)) consumed.add(p.id)
    const inv = V.invited(T)
    if (!inv.length) continue
    invited.set(T, inv)
    if (!mem.has(T) && !ban.has(T)) pending.set(T, inv)
  }
  const profile = new Map<string, AclContent>()
  for (const T of ix.profileBy.keys()) {
    const p = V.profileOf(T)
    if (p) profile.set(T, p)
  }
  const channels = new Map<string, AclContent>()
  for (const id of ix.channelEv.keys()) {
    const ch = V.channel(id)
    if (ch) channels.set(id, ch)
  }
  const roleMeta = new Map<string, AclContent>()
  for (const R of ix.roleMetaEv.keys()) {
    const m = V.roleMetaOf(R)
    if (m) roleMeta.set(R, m)
  }
  const profileReset = new Map<string, ResetFact>()
  for (const T of ix.profileResetEv.keys()) {
    const r = V.profileResetOf(T)
    if (r) profileReset.set(T, r)
  }
  const categories = new Map<string, AclContent>()
  for (const id of ix.categoryEv.keys()) {
    const c = V.categoryOf(id)
    if (c) categories.set(id, c)
  }
  const intake = new Map<string, AclContent>()
  for (const ch of ix.intakeEv.keys()) {
    const c = V.intakeOf(ch)
    if (c) intake.set(ch, c)
  }
  const annc = new Map<string, AclContent>()
  for (const ch of ix.anncEv.keys()) {
    const c = V.anncOf(ch)
    if (c) annc.set(ch, c)
  }
  const forums = new Map<string, ForumOptions>()
  if (FORUMS_ENABLED)
    for (const ch of ix.forumConfigEv.keys()) {
      const options = V.forumOf(ch)
      if (options) forums.set(ch, options)
    }
  const channelFeatures = new Map<string, AclContent>()
  for (const ch of ix.channelFeaturesEv.keys()) {
    const value = V.featuresOf(ch)
    if (value) channelFeatures.set(ch, value)
  }
  const chcats = new Map<string, AclContent>()
  for (const ch of ix.chcatEv.keys()) {
    const c = V.chcatOf(ch)
    if (c) chcats.set(ch, c)
  }
  const chseps = new Map<string, AclContent>()
  for (const id of ix.chsepEv.keys()) {
    const c = V.chsepOf(id)
    if (c) chseps.set(id, c)
  }
  const overwrites = new Map<string, Map<string, AclContent>>()
  for (const [key, xs] of ix.chpermEv) {
    const { ch, subj } = ix.ev[xs[0]].c
    const o = V.overwrite(ch ?? '', subj ?? '')
    if (!o) continue
    let m = overwrites.get(ch ?? '')
    if (!m) overwrites.set(ch ?? '', (m = new Map()))
    m.set(subj ?? key, o)
  }
  const timeouts = new Map<string, number>()
  for (const T of ix.timeoutEv.keys()) {
    const until = V.timeoutOf(T)
    if (until !== undefined) timeouts.set(T, until)
  }
  const admins = new Map<string, AdminFact>()
  for (const T of ix.adminEv.keys()) {
    const a = V.adminOf(T)
    if (a) admins.set(T, a)
  }
  return {
    rules: V.rules,
    owners: new Set(ix.owners),
    upgraded: ix.upgradeEv.filter(x => V.inE(x)).map(x => ix.ids[x]),
    mem,
    ban,
    effBanK,
    invited,
    pending,
    roles,
    pos,
    bits,
    holds,
    devs,
    revoked,
    codes,
    codeIssuer,
    profile,
    setting: V.setting(),
    channels,
    overwrites,
    roleMeta,
    profileMode: V.profileModeOf(),
    profileReset,
    about: V.aboutOf(),
    memberList: V.memberListOf(),
    colors: V.colorsOf(),
    features: V.featuresOf(),
    ...(forums.size ? { forums } : {}),
    channelFeatures,
    intake,
    annc,
    followWrites: V.followStamps(),
    fol: V.follows(false),
    fwr: V.follows(true),
    hooks: V.hooksOf(),
    hooksOut: V.outHooksOf(),
    frames: V.framesOf(),
    guestMods: V.guestModsOf(),
    joinMode: V.joinModeOf(),
    joins: V.joinsOf(),
    files: V.filesOf(),
    autoState: V.autoStateOf(),
    visitors: V.visitorsOf(),
    categories,
    chcats,
    store: V.storeOf(),
    storeWrites: V.storeWrites(),
    chseps,
    addsTo,
    consumed,
    codeOk,
    codeDead,
    timeouts,
    admins,
    from: fromOf(ix),
  }
}

export const fromOf = (ix: Ix): string | undefined =>
  ix.genesis < 0 ? undefined : ix.ev[ix.genesis].c.from?.srv

// A view over explicit sets of ids.
class SetView extends View {
  constructor(
    ix: Ix,
    public voidS: Has<string>,
    public effS: Has<string>,
    public XS: Has<string>
  ) {
    super(ix)
  }
  inE() {
    return true
  }
  isVoid(x: number) {
    return this.voidS.has(this.ix.ids[x])
  }
  isEff(x: number) {
    return this.effS.has(this.ix.ids[x])
  }
  isXv(x: number) {
    return this.XS.has(this.ix.ids[x])
  }
}

// facts(E, void, eff) for a causally closed set E (the model's `facts`).
export function facts(
  E: Iterable<string>,
  voidS: Has<string>,
  eff: Has<string>,
  cx: Ctx,
  X: Has<string> = new Set<string>()
): Facts {
  return fullFacts(new SetView(Ix.of(E, cx), voidS, eff, X))
}

const EMPTY_FACTS: Facts = {
  rules: undefined,
  owners: new Set(),
  upgraded: [],
  mem: new Set(),
  ban: new Set(),
  effBanK: new Map(),
  invited: new Map(),
  pending: new Map(),
  roles: new Set(),
  pos: new Map(),
  bits: new Map(),
  holds: new Map(),
  devs: new Map(),
  revoked: new Set(),
  codes: new Map(),
  codeIssuer: new Map(),
  profile: new Map(),
  setting: undefined,
  channels: new Map(),
  overwrites: new Map(),
  roleMeta: new Map(),
  profileMode: undefined,
  profileReset: new Map(),
  about: undefined,
  memberList: undefined,
  colors: undefined,
  features: undefined,
  channelFeatures: new Map(),
  intake: new Map(),
  annc: new Map(),
  followWrites: new Map(),
  fol: new Map(),
  fwr: new Map(),
  hooks: new Map(),
  hooksOut: new Map(),
  frames: new Map(),
  guestMods: new Map(),
  joinMode: undefined,
  joins: undefined,
  files: undefined,
  autoState: undefined,
  visitors: undefined,
  categories: new Map(),
  chcats: new Map(),
  store: undefined,
  storeWrites: new Set(),
  chseps: new Map(),
  addsTo: new Map(),
  consumed: new Set(),
  codeOk: new Set(),
  codeDead: new Set(),
  timeouts: new Map(),
  admins: new Map(),
  from: undefined,
}

// The admission state of a genesis: the empty set.
export const emptyResult = (): EvalResult => ({
  facts: EMPTY_FACTS,
  X: new Set(),
  tail: new Set(),
  cut: new Map(),
  eff: new Set(),
  void: new Set(),
  F: new Map(),
  FI: new Map(),
  RF: new Set(),
  PC: new Set(),
})
