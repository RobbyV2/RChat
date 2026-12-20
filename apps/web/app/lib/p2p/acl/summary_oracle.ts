// The independent TypeScript summary builder for the ACL differential
// tests and benchmark world. Production deltas come from the Rust evaluator.
import { CATEGORIES_MAX, SEPARATORS_MAX } from './constants.gen'
import { FORUMS_ENABLED } from '../../forum/rules'
import { timeoutWrite, type EvalResult } from './facts'
import type { Ix } from './reach'
import { roomMode } from '../../profile_fields'
import { CATEGORY_STYLES, SEPARATOR_STYLES } from '../../categories'
import {
  dict,
  emptySummary,
  type CategorySum,
  type ChcatSum,
  type CodeSum,
  type Membership,
  type MemberSum,
  type OverSum,
  type RoleSum,
  type SeparatorSum,
  type Summary,
} from './summary'
import {
  banEnd,
  banReason,
  banTerms,
  cmp,
  EVERYONE,
  gt,
  permsQ,
  poster,
  rank,
  evalLimits,
  timeoutEnd,
  timeoutReason,
  type AclContent,
  type Rank,
} from './rules'

// The fields of a role's look, each read where it has the right type.
export const ROLE_LOOKS = ['icon', 'hoist', 'tint', 'dpos'] as const
const ROLE_META = new Set<string>([
  'role',
  'name',
  'color',
  'ment',
  'disappear_seconds',
  ...ROLE_LOOKS,
])
const ICON_MAX = 64

const lookOk: Record<(typeof ROLE_LOOKS)[number], (x: unknown) => boolean> = {
  icon: x => typeof x === 'string' && x.length <= ICON_MAX,
  hoist: x => typeof x === 'boolean',
  tint: x => typeof x === 'boolean',
  dpos: x => x === null || Number.isSafeInteger(x),
}

// The roles: position, bits, and the name, color and looks of their latest `role_meta`, else
// of their creation.
export const rolesOf = (F: EvalResult['facts'], ix: Ix) => {
  const roles = dict<RoleSum>()
  for (const R of F.roles) {
    const c = ix.ev[ix.roleCreate.get(R)!]?.c
    const m = F.roleMeta.get(R)
    const r: RoleSum = { pos: F.pos.get(R) ?? 0, bits: F.bits.get(R) ?? 0 }
    const name = typeof m?.name === 'string' ? m.name : c?.name
    const color = typeof m?.color === 'number' ? m.color : c?.color
    if (typeof name === 'string') r.name = name
    if (typeof color === 'number') r.color = color
    for (const k of ROLE_LOOKS) {
      const v = m && lookOk[k](m[k]) ? m[k] : c && lookOk[k](c[k]) ? c[k] : undefined
      if (v !== undefined) (r as unknown as Record<string, unknown>)[k] = v
    }
    if (typeof m?.disappear_seconds === 'number') r.disappear_seconds = m.disappear_seconds
    if (typeof m?.ment === 'boolean') r.ment = m.ment
    const extra = m ? Object.entries(m).filter(([k]) => !ROLE_META.has(k)) : []
    if (extra.length) r.extra = Object.fromEntries(extra)
    roles[R] = r
  }
  return roles
}

// The overwrites that allow or deny something, by channel and subject.
export const overwritesOf = (F: EvalResult['facts']) => {
  const out = dict<Record<string, OverSum>>()
  for (const [ch, ov] of F.overwrites)
    for (const [subj, c] of ov) {
      const allow = typeof c.allow === 'number' ? c.allow : 0
      const deny = typeof c.deny === 'number' ? c.deny : 0
      if (allow || deny) (out[ch] ??= dict<OverSum>())[subj] = { allow, deny }
    }
  return out
}

const extraOf = (c: AclContent, known: ReadonlySet<string>) => {
  const extra = Object.entries(c).filter(([k]) => !known.has(k))
  return extra.length ? Object.fromEntries(extra) : undefined
}
const CATEGORY_FIELDS = new Set(['id', 'name', 'pos', 'gone'])
const CHCAT_FIELDS = new Set(['ch', 'cat', 'sync'])
const CHSEP_FIELDS = new Set(['id', 'label', 'cat', 'pos', 'gone'])
// A style this version knows, else undefined (and the written value stays an unknown field).
const styleIn = <S extends string>(styles: readonly S[], x: unknown): S | undefined =>
  styles.find(s => s === x)
const shortIdOr = (x: unknown) => (typeof x === 'string' && x !== '' && x.length <= 64 ? x : null)

// The live categories (not gone), the CATEGORIES_MAX lowest by place then id.
export const categoriesOf = (F: EvalResult['facts']) => {
  const live = [...F.categories]
    .filter(([, c]) => c.gone !== true && typeof c.name === 'string')
    .map(([id, c]): [string, CategorySum] => {
      const sum: CategorySum = { name: c.name as string, pos: c.pos as number }
      const style = styleIn(CATEGORY_STYLES, c.style)
      if (style) sum.style = style
      const extra = extraOf(c, style ? new Set([...CATEGORY_FIELDS, 'style']) : CATEGORY_FIELDS)
      if (extra) sum.extra = extra
      return [id, sum]
    })
    .sort(([a, x], [b, y]) => x.pos - y.pos || (a < b ? -1 : a > b ? 1 : 0))
    .slice(0, CATEGORIES_MAX)
  const out = dict<CategorySum>()
  for (const [id, c] of live) out[id] = c
  return out
}

// The live separators (not gone), the SEPARATORS_MAX lowest by place then id. A category that
// isn't a short id reads as none.
export const separatorsOf = (F: EvalResult['facts']) => {
  const live = [...F.chseps]
    .filter(([, c]) => c.gone !== true && typeof c.label === 'string')
    .map(([id, c]): [string, SeparatorSum] => {
      const sum: SeparatorSum = {
        label: c.label as string,
        cat: shortIdOr(c.cat),
        pos: c.pos as number,
      }
      const style = styleIn(SEPARATOR_STYLES, c.style)
      if (style) sum.style = style
      const extra = extraOf(c, style ? new Set([...CHSEP_FIELDS, 'style']) : CHSEP_FIELDS)
      if (extra) sum.extra = extra
      return [id, sum]
    })
    .sort(([a, x], [b, y]) => x.pos - y.pos || (a < b ? -1 : a > b ? 1 : 0))
    .slice(0, SEPARATORS_MAX)
  const out = dict<SeparatorSum>()
  for (const [id, c] of live) out[id] = c
  return out
}

// The category of each channel that has a `chcat`.
export const chcatsOf = (F: EvalResult['facts']) => {
  const out = dict<ChcatSum>()
  for (const [ch, c] of F.chcats) {
    const sum: ChcatSum = { cat: (c.cat as string | null) ?? null, sync: c.sync === true }
    const extra = extraOf(c, CHCAT_FIELDS)
    if (extra) sum.extra = extra
    out[ch] = sum
  }
  return out
}

// What the builder reads of a room: its index and current state, the evaluation behind it, its
// heads, and the stored events it dropped. Read once per build; nothing here changes during one.
export interface SumEval {
  inS(i: number): boolean
  isVoidI(i: number): boolean
  isEffI(i: number): boolean
  readonly X: ArrayLike<number>
}
export interface SummarySource {
  readonly ix: Ix
  readonly unknownRules: number | undefined
  readonly unknownCount: number
  readonly gone: ReadonlyMap<string, boolean>
  state(): EvalResult
  evaluation(): SumEval
  heads(ok: (i: number) => boolean): string[]
}

// What a summary keeps for the next: an identity's entry is worked out again only when an event
// whose status changed (or a new one) touches it (its author, target or revoked device's identity;
// every holder of a role it writes; everyone for @everyone's bits or the genesis), or a code it
// was invited with changed. Roles, channels, codes and the rest are small and built each time.
export interface SumMemo {
  ix: Ix
  codes: Uint8Array
  members: Record<string, MemberSum>
  usable: string
}

// The summary of `src`, from scratch, or reusing the entries of `prev` (the memo of the build
// before, of the same index) that nothing touched since. `memo` is what the next build reuses;
// none when there is nothing to summarize yet.
export function buildSummary(
  src: SummarySource,
  prev?: SumMemo
): { summary: Summary; memo?: SumMemo } {
  const ix = src.ix
  if (src.unknownRules !== undefined)
    return { summary: { ...emptySummary(), rules: src.unknownRules, count: src.unknownCount } }
  if (ix.genesis < 0) return { summary: emptySummary() }
  const S = src.state()
  const F = S.facts
  const fe = src.evaluation()
  const codes = dict<CodeSum>()
  for (const [id, cf] of F.codes) {
    const c = ix.ev[ix.codeEv.get(id)!].c
    const x: CodeSum = { a: cf.a, h: c.h }
    if (typeof c.label === 'string') x.label = c.label
    if (typeof c.exp === 'number') x.exp = c.exp
    if (typeof c.ch === 'string' && c.ch.length > 0 && c.ch.length <= 64) x.ch = c.ch
    if (Number.isInteger(c.max) && (c.max as number) >= 1 && (c.max as number) <= 100)
      x.max = c.max as number
    codes[id] = x
  }
  const usable = [...F.codeOk]
    .filter(c => !F.codeDead.has(c))
    .sort()
    .join(',')
  const status = new Uint8Array(ix.n)
  for (let i = 0; i < ix.n; i++)
    status[i] =
      (fe.inS(i) ? 1 : 0) | (fe.isVoidI(i) ? 2 : 0) | (fe.isEffI(i) ? 4 : 0) | (fe.X[i] ? 8 : 0)
  const memo = prev?.ix !== ix ? undefined : prev
  let all = !memo
  const touched = new Set<string>()
  const touch = (i: number) => {
    const e = ix.ev[i]
    const c = e.c
    touched.add(e.a)
    if (typeof c.to === 'string') touched.add(c.to)
    if (typeof c.ik === 'string') touched.add(c.ik)
    const R = e.t === 'role_create' ? e.id : typeof c.role === 'string' ? c.role : undefined
    if (e.t === 'genesis' || R === EVERYONE) all = true
    else if (R !== undefined && e.t.startsWith('role_'))
      for (const T of ix.heldBy.get(R) ?? []) touched.add(T)
  }
  if (memo) {
    let any = false
    for (let i = 0; i < ix.n && !all; i++)
      if (i >= memo.codes.length || status[i] !== memo.codes[i]) {
        touch(i)
        any = true
      }
    // Any event of a third member may vouch for a pending invite, or stop doing so (W3(e)).
    if (any) for (const ik of F.pending.keys()) touched.add(ik)
    // A reset counts by its author's standing: whoever they reset is worked out with them.
    for (const a of [...touched]) for (const T of ix.profileResetBy.get(a) ?? []) touched.add(T)
    if (memo.usable !== usable)
      for (const l of ix.codeAdds.values())
        for (const g of l) if (typeof ix.ev[g].c.to === 'string') touched.add(ix.ev[g].c.to)
  }
  const members = Object.assign(dict<MemberSum>(), all ? {} : memo!.members)
  const who = all
    ? new Set<string>([
        ...ix.byAuthor.keys(),
        ...ix.addEv.keys(),
        ...ix.banEv.keys(),
        ...ix.remEv.keys(),
      ])
    : touched
  for (const ik of who) {
    delete members[ik]
    const sum = memberSum(src, ik)
    if (sum) members[ik] = sum
  }
  const roles = rolesOf(F, ix)
  const channels = dict<AclContent>()
  for (const [id, c] of F.channels) channels[id] = c
  const overwrites = overwritesOf(F)
  const categories = categoriesOf(F)
  const chcats = chcatsOf(F)
  const separators = separatorsOf(F)
  const gone = src.gone
  return {
    summary: {
      rules: ix.ev[ix.genesis].c.rules ?? null,
      owners: [...F.owners],
      creator: ix.ev[ix.genesis].a,
      born: ix.ev[ix.genesis].ts,
      members,
      roles,
      everyone: F.bits.get(EVERYONE) ?? 0,
      channels,
      overwrites,
      categories,
      chcats,
      separators,
      settings: F.setting ?? null,
      profiles: roomMode(F.profileMode) ?? null,
      about: F.about ?? null,
      store: F.store ?? null,
      memberList: F.memberList ?? null,
      colors: F.colors ?? null,
      features: F.features ?? null,
      ...(FORUMS_ENABLED ? { forums: Object.fromEntries(F.forums ?? []) } : {}),
      channelFeatures: Object.fromEntries(F.channelFeatures),
      intake: Object.fromEntries(F.intake),
      annc: Object.fromEntries(F.annc),
      followWrites: Object.fromEntries(F.followWrites),
      fol: Object.fromEntries(F.fol),
      fwr: Object.fromEntries(F.fwr),
      hooks: Object.fromEntries(F.hooks),
      hooksOut: Object.fromEntries(F.hooksOut),
      frames: Object.fromEntries(F.frames),
      guestMods: Object.fromEntries(F.guestMods),
      joinMode: F.joinMode ?? null,
      joins: F.joins ?? null,
      files: F.files ?? null,
      autoState: F.autoState ?? null,
      visitors: F.visitors ?? null,
      codes,
      upgraded: F.upgraded.length > 0,
      upgrades: [...F.upgraded],
      forks: [...S.F].filter(([, f]) => f < Infinity).map(([v]) => v),
      heads: src.heads(i => !gone.has(ix.ids[i])),
      count: ix.n - gone.size,
      ownerCount: [...F.owners].reduce((n, o) => n + (ix.byAuthor.get(o)?.length ?? 0), 0),
    },
    memo: { ix, codes: status, members, usable },
  }
}

// One identity's entry of the summary (none for someone who was never let in).
function memberSum(src: SummarySource, ik: string): MemberSum | undefined {
  const ix = src.ix
  const F = src.state().facts
  const fe = src.evaluation()
  const m: Membership = F.mem.has(ik)
    ? 'join'
    : F.ban.has(ik)
      ? 'ban'
      : F.pending.has(ik)
        ? 'invite'
        : 'leave'
  if (m === 'leave' && !(ix.memEv.get(ik)?.length || ix.addEv.get(ik)?.length)) return undefined
  if (!ix.byAuthor.has(ik) && !ix.addEv.has(ik) && !ix.banEv.has(ik) && !ix.remEv.has(ik))
    return undefined
  const sum: MemberSum = {
    m,
    rank: rank(F, ik),
    perms: m === 'join' ? permsQ(F, ik) : 0,
    roles: [...(F.holds.get(ik) ?? [])],
    devs: [...(F.devs.get(ik) ?? [])],
    profile: F.profile.get(ik) ?? null,
  }
  const admin = m === 'join' ? F.admins.get(ik) : undefined
  if (admin) sum.admin = { bits: admin.bits, adm: admin.adm }
  if (m === 'leave' || m === 'ban') {
    let last = -1
    for (const d of ix.remEv.get(ik) ?? []) if (fe.isEffI(d) && d > last) last = d
    if (last >= 0) {
      sum.rem = ix.ids[last]
      sum.by = ix.ev[last].a
      sum.remT = ix.ev[last].t
      sum.remTs = ix.ev[last].ts
    }
  }
  // Out with no removal of their own: who let them in, read from their latest join (cut).
  if (m === 'leave' && !sum.rem) {
    let j = -1
    for (const g of ix.memEv.get(ik) ?? []) if (g > j && fe.inS(g) && ix.ev[g].t === 'join') j = g
    if (j >= 0) letIn(src, sum, ik, j)
  }
  if (m === 'invite') {
    sum.adds = (F.pending.get(ik) ?? []).map(p => p.id)
    sum.inviters = [...new Set((F.pending.get(ik) ?? []).map(p => p.a))]
    if (!sum.adds.some(id => vouched(src, id, ik))) sum.waits = true
  }
  if (m === 'ban') {
    let k: Rank | undefined
    for (const r of F.effBanK.get(ik) ?? []) if (!k || gt(r, k)) k = r
    if (k) sum.banRank = k
    const rules = ix.ev[ix.genesis]?.c.rules
    const unbans = ix.unbanEv.get(ik) ?? []
    const standing = (ix.banEv.get(ik) ?? []).filter(
      b =>
        fe.inS(b) &&
        fe.isEffI(b) &&
        !unbans.some(
          u => fe.inS(u) && !fe.isVoidI(u) && ix.before(b, u) && cmp(ix.k(u), ix.k(b)) >= 0
        )
    )
    const terms = standing.map(b => ({
      by: ix.ev[b].a,
      ts: ix.ev[b].ts,
      ...banTerms(rules, ix.ev[b]),
    }))
    const end = banEnd(terms)
    if (end) {
      sum.banUntil = end.until
      sum.banBy = end.by
    }
    const reason = banReason(terms)
    if (reason !== null) sum.banReason = reason
  }
  if (m === 'join') {
    let j = -1
    for (const g of ix.memEv.get(ik) ?? []) if (fe.inS(g) && !fe.isVoidI(g) && g > j) j = g
    if (j >= 0) {
      sum.joinTs = ix.ev[j].ts
      sum.joinId = ix.ids[j]
    }
    if (j >= 0 && ix.ev[j].t === 'join') letIn(src, sum, ik, j)
    const reset = F.profileReset.get(ik)
    if (reset) sum.reset = reset
    const b = sum.profile?.binding ?? (j >= 0 ? ix.ev[j].c.binding : undefined)
    if (typeof b === 'string') sum.binding = b
    const t = timeoutWrite(
      ix,
      ik,
      x => fe.inS(x) && !fe.isVoidI(x),
      x => fe.inS(x) && fe.isEffI(x)
    )
    if (t !== undefined) {
      sum.timeoutUntil = timeoutEnd(ix.ev[t])
      sum.timeoutBy = ix.ev[t].a
      const reason = timeoutReason(ix.ev[t].c)
      if (reason !== null) sum.timeoutReason = reason
    }
  }
  return sum
}

// Who let `ik` in by its join `j`: the author of the latest invite of it in j's past, and the
// issuer of the code that invite named.
function letIn(src: SummarySource, sum: MemberSum, ik: string, j: number) {
  const inv = inviteOf(src.ix, src.evaluation(), ik, j)
  if (!inv) return
  const ix = src.ix
  sum.via = poster(ix.ev[inv.add])
  const id = ix.ev[inv.add].c.code
  if (typeof id === 'string') sum.codeId = id
  if (inv.code === undefined) return
  sum.code = ix.ev[inv.code].a
  const label = ix.ev[inv.code].c.label
  if (typeof label === 'string') sum.codeLabel = label
}

// The invite join `j` of `ik` used (the latest admitted `add` of `ik` in its past), and the
// `code` event that invite names.
export function inviteOf(
  ix: Ix,
  fe: Pick<SumEval, 'inS'>,
  ik: string,
  j: number
): { add: number; code: number | undefined } | null {
  let add = -1
  for (const a of ix.addEv.get(ik) ?? []) if (a > add && fe.inS(a) && ix.has(j, a)) add = a
  if (add < 0) return null
  const code = ix.ev[add].c.code
  return { add, code: code === undefined ? undefined : ix.codeEv.get(code) }
}

// Whether the invite `add` of `to` lets a join in by W3(e): an owner's, or one that an admitted
// ACL event of a third identity has in its past (looked for among its descendants).
function vouched(src: SummarySource, add: string, to: string) {
  const ix = src.ix
  const fe = src.evaluation()
  const p = ix.at.get(add)
  if (p === undefined) return true
  const by = poster(ix.ev[p])
  if (src.state().facts.owners.has(by)) return true
  const seen = new Set<number>([p])
  const queue = [...ix.kids[p]]
  const walk = evalLimits(ix.cx).acl.vouchWalk
  for (let at = 0; at < queue.length && seen.size < walk; at++) {
    const q = queue[at]
    if (seen.has(q)) continue
    seen.add(q)
    const a = poster(ix.ev[q])
    if (fe.inS(q) && !fe.X[q] && a !== by && a !== to) return true
    for (const k of ix.kids[q]) if (!seen.has(k)) queue.push(k)
  }
  return seen.size >= walk
}
