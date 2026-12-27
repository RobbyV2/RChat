// Notification settings are cached per account. Signed-in accounts sync their hosted rules.
// Rules sit on servers (by name), channels and DMs (by id), and P2P conversations (by room id). A
// channel without its own level uses its server's; a muted server mutes its channels. Expired
// mutes are ignored and pruned.

import type { GroupKind } from './types'
import { loaded, sharedRules } from './perms'
import { time } from './platform/time'
import { defineSetting } from './settings'
import { anything, bool, jsonOr, lit, obj, orElse } from './schema'

export type Level = 'all' | 'mentions' | 'nothing' | 'new_posts'
export type MuteUntil = number | 'forever'

export interface Rule {
  level?: Level
  muteUntil?: MuteUntil
  // servers only: group mentions that neither toast nor badge
  suppressEveryone?: boolean
  suppressRoles?: boolean
}

export const PUSH_KINDS = [
  'dms',
  'mentions',
  'replies',
  'calls',
  'friend_requests',
  'p2p_wakes',
] as const
export type PushKind = (typeof PUSH_KINDS)[number]
export interface QuietHours {
  start: number
  end: number
  zone: string
}

export const readQuiet = (value: unknown): QuietHours | null => {
  if (!value || typeof value !== 'object') return null
  const { start, end, zone } = value as Partial<QuietHours>
  if (
    typeof start !== 'number' ||
    typeof end !== 'number' ||
    !Number.isInteger(start) ||
    !Number.isInteger(end) ||
    start < 0 ||
    end < 0 ||
    start >= 1440 ||
    end >= 1440 ||
    start === end ||
    typeof zone !== 'string' ||
    !zone ||
    zone.length > 100
  )
    return null
  try {
    new Intl.DateTimeFormat('en', { timeZone: zone })
  } catch {
    return null
  }
  return { start, end, zone }
}

const disabledKinds = (value: unknown): Partial<Record<PushKind, false>> | undefined => {
  if (!value || typeof value !== 'object') return
  const pairs = PUSH_KINDS.filter(k => (value as Record<string, unknown>)[k] === false).map(k => [
    k,
    false,
  ])
  return pairs.length ? Object.fromEntries(pairs) : undefined
}

export interface NotifyPrefs {
  v: 1
  servers: Record<string, Rule>
  channels: Record<string, Rule>
  dms: Record<string, Rule>
  p2p: Record<string, Rule>
  desktop: boolean
  kinds?: Partial<Record<PushKind, false>>
  quietHours?: QuietHours
  // Only explicit thread choices. Hosted thread keys are t{id}; peer keys include the local identity.
  threads?: Record<string, boolean>
}

export type NotifyScope =
  | { kind: 'server'; name: string }
  | { kind: 'channel'; id: number; server: string | null }
  | { kind: 'dm'; id: number }
  | { kind: 'p2p'; room: string }
  // A P2P server, and one of its channels (which uses the server's level unless it has its own).
  | { kind: 'p2ps'; room: string }
  | { kind: 'p2pc'; room: string; ch: string }

export interface Resolved {
  level: Level
  muted: boolean
}

// Rule tables have no prototype and are read with own-property checks, so an imported document
// with keys like `__proto__` or `constructor` can't reach Object.prototype.
type Rules = Record<string, Rule>

const table = (from?: Rules): Rules => Object.assign(Object.create(null) as Rules, from)

const ruleIn = (rules: Rules, key: string): Rule | undefined =>
  Object.hasOwn(rules, key) ? rules[key] : undefined

export const EMPTY_NOTIFY: NotifyPrefs = {
  v: 1,
  servers: table(),
  channels: table(),
  dms: table(),
  p2p: table(),
  desktop: false,
}

const LEVEL_CODE: Record<Level, number> = { all: 1, mentions: 2, nothing: 3, new_posts: 1 }
const WIRE_LEVELS: readonly Level[] = ['nothing', 'all', 'mentions', 'nothing']
const muteCode = (until?: MuteUntil) => (until === 'forever' ? -1 : (until ?? 0))

export const LEVELS: { level: Level; label: string }[] = [
  { level: 'all', label: 'All messages' },
  { level: 'mentions', label: 'Only @mentions' },
  { level: 'nothing', label: 'Nothing' },
]

export const FORUM_LEVELS = [
  LEVELS[0],
  { level: 'new_posts' as const, label: 'New posts' },
  ...LEVELS.slice(1),
]
export const levelLabel = (level: Level) =>
  FORUM_LEVELS.find(l => l.level === level)?.label ?? level

const MINUTE = 60_000

export const MUTE_CHOICES: { label: string; ms: number | null }[] = [
  { label: '15 minutes', ms: 15 * MINUTE },
  { label: '1 hour', ms: 60 * MINUTE },
  { label: '3 hours', ms: 180 * MINUTE },
  { label: '8 hours', ms: 480 * MINUTE },
  { label: '24 hours', ms: 1440 * MINUTE },
  { label: 'Until I turn it back on', ms: null },
]

export const muteUntilFor = (ms: number | null, now: number): MuteUntil =>
  ms === null ? 'forever' : now + ms

export const notifyKey = (username: string | null) => `rchat_notify:${username ?? 'guest'}`

const isLevel = (x: unknown): x is Level => x === 'all' || x === 'mentions' || x === 'nothing'

const isUntil = (x: unknown): x is MuteUntil =>
  x === 'forever' || (typeof x === 'number' && Number.isFinite(x) && x > 0)

// Storage can be decoded by the settings importer before the application has loaded its rules.
const keepMute = (until: MuteUntil, now: number) => until === 'forever' || until > now
const muteActive = (until: MuteUntil, now: number) =>
  loaded() ? sharedRules().notify_mute_active(muteCode(until), now) : keepMute(until, now)

const ruleOfJson = (x: unknown, now: number, channel: boolean): Rule | null => {
  if (typeof x !== 'object' || x === null || Array.isArray(x)) return null
  const { level, muteUntil, suppressEveryone, suppressRoles } = x as Record<string, unknown>
  const rule: Rule = {}
  if (isLevel(level) || (channel && level === 'new_posts')) rule.level = level
  if (isUntil(muteUntil) && muteActive(muteUntil, now)) rule.muteUntil = muteUntil
  if (suppressEveryone === true) rule.suppressEveryone = true
  if (suppressRoles === true) rule.suppressRoles = true
  return hasContent(rule) ? rule : null
}

const hasContent = (rule: Rule) =>
  !!rule.level || rule.muteUntil !== undefined || !!rule.suppressEveryone || !!rule.suppressRoles

const MAX_RULES = 5000

const rulesOf = (x: unknown, now: number, key: (k: string) => boolean, channel = false) => {
  const out = table()
  if (typeof x !== 'object' || x === null || Array.isArray(x)) return out
  for (const [k, v] of Object.entries(x).slice(0, MAX_RULES)) {
    const rule = key(k) ? ruleOfJson(v, now, channel) : null
    if (rule) out[k] = rule
  }
  return out
}

const isServerName = (k: string) => k.length > 0 && k.length <= 64 && k !== '__proto__'
const isIdKey = (k: string) => /^[1-9]\d{0,15}$/.test(k)
// A P2P room id: base64url of 32 bytes.
// A P2P room ("{room}") or a P2P server channel ("{room}/{channel}").
const isRoomKey = (k: string) => /^[A-Za-z0-9_-]{43}(\/[A-Za-z0-9_-]{11})?$/.test(k)

const hostedThread = /^t[1-9]\d{0,15}$/
const peerThread =
  /^(?:identity\/[A-Za-z0-9_-]{1,64}\/)?p2p:[A-Za-z0-9_-]{43}(?:\/[A-Za-z0-9_-]{11})?#[A-Za-z0-9_-]{43}$/

const readThreads = (raw: unknown): Record<string, boolean> | undefined => {
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) return
  const entries = Object.entries(raw)
    .slice(0, MAX_RULES)
    .filter(
      ([key, value]) =>
        (hostedThread.test(key) || peerThread.test(key)) && typeof value === 'boolean'
    )
  return entries.length ? Object.fromEntries(entries) : undefined
}

// Hosted channel threads start with only addressed pings. Direct conversations and existing
// peer conversations also alert for ordinary thread messages under their place's "All" level.
export const followsThread = (p: NotifyPrefs, key: string, byDefault: boolean): boolean =>
  p.threads && Object.hasOwn(p.threads, key) ? p.threads[key] : byDefault

export const setThreadFollow = (
  p: NotifyPrefs,
  key: string,
  follow: boolean,
  byDefault: boolean
): NotifyPrefs => {
  if (
    (!hostedThread.test(key) && !peerThread.test(key)) ||
    followsThread(p, key, byDefault) === follow
  )
    return p
  const threads = { ...p.threads }
  if (follow !== byDefault) threads[key] = follow
  else delete threads[key]
  if (Object.keys(threads).length) return { ...p, threads }
  const { threads: _threads, ...rest } = p
  return rest
}

export const hostedThreadFollows = (
  threads: NotifyPrefs['threads']
): Record<string, boolean> | undefined =>
  readThreads(
    Object.fromEntries(Object.entries(threads ?? {}).filter(([key]) => hostedThread.test(key)))
  )

const notifyPrefs = obj({
  v: lit(1),
  servers: anything,
  channels: anything,
  dms: anything,
  p2p: anything,
  desktop: orElse(bool, false),
  threads: anything,
  kinds: anything,
  quietHours: anything,
})

export const parseNotify = (raw: string | null, now = time().now()): NotifyPrefs => {
  const read = jsonOr(raw, notifyPrefs, null)
  if (!read) return EMPTY_NOTIFY
  const follows = readThreads(read.threads)
  const disabled = disabledKinds(read.kinds)
  const quiet = readQuiet(read.quietHours)
  return {
    v: 1,
    servers: rulesOf(read.servers, now, isServerName),
    channels: rulesOf(read.channels, now, isIdKey, true),
    dms: rulesOf(read.dms, now, isIdKey),
    p2p: rulesOf(read.p2p, now, isRoomKey),
    desktop: read.desktop,
    ...(follows && { threads: follows }),
    ...(disabled && { kinds: disabled }),
    ...(quiet && { quietHours: quiet }),
  }
}

export function setKind(p: NotifyPrefs, kind: PushKind, on: boolean): NotifyPrefs {
  const kinds = disabledKinds({ ...p.kinds, [kind]: on })
  return { ...p, kinds }
}

let localClock: { zone: string; format: Intl.DateTimeFormat } | undefined

/** An absent kind is an ordinary server message. Quiet hours apply to every audible arrival. */
export function allowsAlert(p: NotifyPrefs, kind: PushKind | null, now: number): boolean {
  if (kind && p.kinds?.[kind] === false) return false
  const quiet = p.quietHours
  if (!quiet) return true
  if (!loaded()) return false
  try {
    if (localClock?.zone !== quiet.zone)
      localClock = {
        zone: quiet.zone,
        format: new Intl.DateTimeFormat('en-GB', {
          timeZone: quiet.zone,
          hour: '2-digit',
          minute: '2-digit',
          hourCycle: 'h23',
        }),
      }
    const parts = localClock.format.formatToParts(now)
    const minute =
      Number(parts.find(p => p.type === 'hour')?.value) * 60 +
      Number(parts.find(p => p.type === 'minute')?.value)
    return (
      Number.isFinite(minute) && !sharedRules().notify_quiet_minute(quiet.start, quiet.end, minute)
    )
  } catch {
    return false
  }
}

export const notifyValue = (p: NotifyPrefs) => JSON.stringify(p)

export const notifySetting = defineSetting<NotifyPrefs, [string | null]>({
  scope: 'account',
  key: notifyKey,
  decode: parseNotify,
  encode: notifyValue,
})

type Table = 'servers' | 'channels' | 'dms' | 'p2p'

const tableOf = (scope: NotifyScope): [Table, string] => {
  switch (scope.kind) {
    case 'server':
      return ['servers', scope.name]
    case 'channel':
      return ['channels', String(scope.id)]
    case 'dm':
      return ['dms', String(scope.id)]
    case 'p2p':
    case 'p2ps':
      return ['p2p', scope.room]
    case 'p2pc':
      return ['p2p', `${scope.room}/${scope.ch}`]
  }
}

export const ownRule = (p: NotifyPrefs, scope: NotifyScope): Rule | undefined => {
  const [t, key] = tableOf(scope)
  return ruleIn(p[t], key)
}

// The server a channel scope belongs to (it inherits its level and mute), if any.
export const parentScope = (scope: NotifyScope): NotifyScope | null =>
  scope.kind === 'channel' && scope.server !== null
    ? { kind: 'server', name: scope.server }
    : scope.kind === 'p2pc'
      ? { kind: 'p2ps', room: scope.room }
      : null

const serverRule = (p: NotifyPrefs, scope: NotifyScope) =>
  scope.kind === 'channel' && scope.server !== null
    ? ruleIn(p.servers, scope.server)
    : scope.kind === 'p2pc'
      ? ruleIn(p.p2p, scope.room)
      : undefined

const ruleCode = (
  scope: NotifyScope,
  own: Rule | undefined,
  parent: Rule | undefined,
  now: number
) =>
  sharedRules().notify_resolve(
    scope.kind === 'dm' || scope.kind === 'p2p',
    own?.level ? LEVEL_CODE[own.level] : 0,
    parent?.level ? LEVEL_CODE[parent.level] : 0,
    muteCode(own?.muteUntil),
    muteCode(parent?.muteUntil),
    now
  )

// A row may paint before either build of the rules is ready. Keep its notifications quiet
// until the account refreshes its counters on readiness.
const resolvedCode = (p: NotifyPrefs, scope: NotifyScope, now: number) =>
  loaded() ? ruleCode(scope, ownRule(p, scope), serverRule(p, scope), now) : LEVEL_CODE.nothing | 4

export const inheritedLevel = (p: NotifyPrefs, scope: NotifyScope): Level =>
  loaded() ? WIRE_LEVELS[ruleCode(scope, undefined, serverRule(p, scope), 0) & 3] : 'nothing'

export const levelOf = (p: NotifyPrefs, scope: NotifyScope): Level =>
  loaded() && scope.kind === 'channel' && ownRule(p, scope)?.level === 'new_posts'
    ? 'new_posts'
    : WIRE_LEVELS[resolvedCode(p, scope, 0) & 3]

export const mutedOf = (p: NotifyPrefs, scope: NotifyScope, now: number): boolean =>
  (resolvedCode(p, scope, now) & 4) !== 0

export const resolve = (p: NotifyPrefs, scope: NotifyScope, now: number): Resolved => {
  const code = resolvedCode(p, scope, now)
  const posts = loaded() && scope.kind === 'channel' && ownRule(p, scope)?.level === 'new_posts'
  return { level: posts ? 'new_posts' : WIRE_LEVELS[code & 3], muted: (code & 4) !== 0 }
}

// When the scope's own mute ends, or null when it has none (a muted server is not included).
export const muteEnd = (p: NotifyPrefs, scope: NotifyScope, now: number): MuteUntil | null => {
  const until = ownRule(p, scope)?.muteUntil
  return until !== undefined && muteActive(until, now) ? until : null
}

const putRule = (p: NotifyPrefs, scope: NotifyScope, rule: Rule): NotifyPrefs => {
  const [t, key] = tableOf(scope)
  if (key === '__proto__') return p
  const cur = ruleIn(p[t], key)
  if (
    cur?.level === rule.level &&
    cur?.muteUntil === rule.muteUntil &&
    !!cur?.suppressEveryone === !!rule.suppressEveryone &&
    !!cur?.suppressRoles === !!rule.suppressRoles
  )
    return p
  const next = table(p[t])
  const clean: Rule = {}
  if (rule.level) clean.level = rule.level
  if (rule.muteUntil !== undefined) clean.muteUntil = rule.muteUntil
  if (rule.suppressEveryone) clean.suppressEveryone = true
  if (rule.suppressRoles) clean.suppressRoles = true
  if (hasContent(clean)) next[key] = clean
  else if (cur) delete next[key]
  else return p
  return { ...p, [t]: next }
}

// `null` clears the scope's own level. Servers and DMs drop a level equal to their default, so
// only real overrides are stored.
export const setLevel = (p: NotifyPrefs, scope: NotifyScope, level: Level | null): NotifyPrefs => {
  if (level === 'new_posts' && scope.kind !== 'channel') return p
  const cur = ownRule(p, scope) ?? {}
  const plain =
    level === null ||
    (loaded() &&
      parentScope(scope) === null &&
      scope.kind !== 'channel' &&
      level === inheritedLevel(p, scope))
  return putRule(p, scope, { ...cur, level: plain ? undefined : level })
}

export const setMute = (p: NotifyPrefs, scope: NotifyScope, until: MuteUntil | null): NotifyPrefs =>
  putRule(p, scope, { ...(ownRule(p, scope) ?? {}), muteUntil: until ?? undefined })

// Mutes the scope until `until` unless it is already muted for longer (folder mutes).
export const extendMute = (
  p: NotifyPrefs,
  scope: NotifyScope,
  until: MuteUntil,
  now: number
): NotifyPrefs => {
  const end = muteEnd(p, scope, now)
  if (end === 'forever' || (end !== null && until !== 'forever' && end >= until)) return p
  return setMute(p, scope, until)
}

export const resetScope = (p: NotifyPrefs, scope: NotifyScope): NotifyPrefs => putRule(p, scope, {})

export const resetAll = (p: NotifyPrefs): NotifyPrefs => ({
  ...EMPTY_NOTIFY,
  desktop: p.desktop,
  ...(p.kinds && { kinds: p.kinds }),
  ...(p.quietHours && { quietHours: p.quietHours }),
})

export const setDesktop = (p: NotifyPrefs, on: boolean): NotifyPrefs =>
  p.desktop === on ? p : { ...p, desktop: on }

const pruneTable = (rules: Rules, now: number) => {
  let out: Rules | null = null
  for (const [key, rule] of Object.entries(rules)) {
    if (rule.muteUntil === undefined || muteActive(rule.muteUntil, now)) continue
    out ??= table(rules)
    const kept: Rule = { ...rule }
    delete kept.muteUntil
    if (hasContent(kept)) out[key] = kept
    else delete out[key]
  }
  return out ?? rules
}

// Drops expired mutes (and rules left empty). Returns `p` itself when nothing expired.
export const pruneNotify = (p: NotifyPrefs, now: number): NotifyPrefs => {
  const servers = pruneTable(p.servers, now)
  const channels = pruneTable(p.channels, now)
  const dms = pruneTable(p.dms, now)
  const p2p = pruneTable(p.p2p, now)
  return servers === p.servers && channels === p.channels && dms === p.dms && p2p === p.p2p
    ? p
    : { ...p, servers, channels, dms, p2p }
}

const keepTable = (rules: Rules, keep: (key: string) => boolean) => {
  let out: Rules | null = null
  for (const key of Object.keys(rules)) {
    if (keep(key)) continue
    out ??= table(rules)
    delete out[key]
  }
  return out ?? rules
}

export interface KeepScopes {
  server: (name: string) => boolean
  channel: (id: number) => boolean
  dm: (id: number) => boolean
}

// Drops rules for scopes the account is no longer in. Returns `p` itself when all are kept.
export const keepScopes = (p: NotifyPrefs, keep: KeepScopes): NotifyPrefs => {
  const servers = keepTable(p.servers, keep.server)
  const channels = keepTable(p.channels, k => keep.channel(Number(k)))
  const dms = keepTable(p.dms, k => keep.dm(Number(k)))
  return servers === p.servers && channels === p.channels && dms === p.dms
    ? p
    : { ...p, servers, channels, dms }
}

// Moves a server's rule to its new name.
export const renameServerRule = (p: NotifyPrefs, from: string, to: string): NotifyPrefs => {
  const rule = ruleIn(p.servers, from)
  if (!rule || from === to || to === '__proto__') return p
  const servers = table(p.servers)
  delete servers[from]
  servers[to] = rule
  return { ...p, servers }
}

// The earliest timed mute still running, for the one expiry timer.
export const nextExpiry = (p: NotifyPrefs, now: number): number | null => {
  let next: number | null = null
  for (const table of [p.servers, p.channels, p.dms, p.p2p])
    for (const { muteUntil } of Object.values(table))
      if (typeof muteUntil === 'number' && muteUntil > now && (next === null || muteUntil < next))
        next = muteUntil
  return next
}

const sameDay = (a: Date, b: Date) =>
  a.getFullYear() === b.getFullYear() &&
  a.getMonth() === b.getMonth() &&
  a.getDate() === b.getDate()

export const untilText = (until: MuteUntil, now: number, locale?: string): string => {
  if (until === 'forever') return 'until you turn it back on'
  const at = new Date(until)
  const time = at.toLocaleTimeString(locale, { hour: 'numeric', minute: '2-digit' })
  if (sameDay(at, new Date(now))) return `until ${time}`
  const day = at.toLocaleDateString(locale, { month: 'short', day: 'numeric' })
  return `until ${day}, ${time}`
}

export const mutedText = (until: MuteUntil, now: number, locale?: string) =>
  `Muted ${untilText(until, now, locale)}`

// One line for a stored rule, e.g. "Only @mentions, muted until 4:30 PM".
export const ruleSummary = (rule: Rule, now: number, locale?: string): string => {
  const parts: string[] = []
  if (rule.level) parts.push(levelLabel(rule.level))
  if (rule.muteUntil !== undefined && muteActive(rule.muteUntil, now))
    parts.push(
      parts.length
        ? `muted ${untilText(rule.muteUntil, now, locale)}`
        : mutedText(rule.muteUntil, now, locale)
    )
  if (rule.suppressEveryone) parts.push(parts.length ? 'no @everyone' : 'No @everyone')
  if (rule.suppressRoles) parts.push(parts.length ? 'no role mentions' : 'No role mentions')
  return parts.join(', ') || 'Default'
}

export type Suppress = 'everyone' | 'roles'

export const SUPPRESS_LABELS: Record<Suppress, string> = {
  everyone: 'Suppress @everyone and @here',
  roles: 'Suppress role mentions',
}

const suppressField = (which: Suppress) =>
  which === 'everyone' ? 'suppressEveryone' : 'suppressRoles'

export type NotifyServer = string | Extract<NotifyScope, { kind: 'p2ps' }>

const serverScopeOf = (server: NotifyServer): NotifyScope =>
  typeof server === 'string' ? { kind: 'server', name: server } : server

export const suppressedOf = (p: NotifyPrefs, server: NotifyServer, which: Suppress): boolean =>
  !!ownRule(p, serverScopeOf(server))?.[suppressField(which)]

export const setSuppress = (
  p: NotifyPrefs,
  server: NotifyServer,
  which: Suppress,
  on: boolean
): NotifyPrefs => {
  const scope = serverScopeOf(server)
  return putRule(p, scope, { ...(ownRule(p, scope) ?? {}), [suppressField(which)]: on })
}

// The group mention kinds that still notify in a server: `@everyone` and `@here` go with
// "Suppress @everyone and @here", role mentions with "Suppress role mentions".
export const groupKindsShown = (
  p: NotifyPrefs,
  server: NotifyServer | null,
  kinds: readonly GroupKind[]
): GroupKind[] => {
  if (!loaded()) return []
  const rule = server === null ? undefined : ownRule(p, serverScopeOf(server))
  return kinds.filter(kind =>
    sharedRules().notify_allows_group(kind, !!rule?.suppressEveryone, !!rule?.suppressRoles)
  )
}

// The rule for a channel/DM key ("c12", "d5", "p2p:{room}") with the server it belongs to.
export const scopeOfKey = (key: string, server: string | null): NotifyScope | null => {
  if (key.startsWith('p2p:'))
    return isRoomKey(key.slice(4)) ? { kind: 'p2p', room: key.slice(4) } : null
  const id = Number(key.slice(1))
  if (!Number.isSafeInteger(id) || id <= 0) return null
  if (key[0] === 'c') return { kind: 'channel', id, server }
  if (key[0] === 'd') return { kind: 'dm', id }
  return null
}

// Both inboxes pass current, addressed groups. A missing group list is a personal ping.
export function inboxBadge(
  p: NotifyPrefs,
  scope: NotifyScope | null,
  server: NotifyServer | null,
  groups?: readonly GroupKind[]
) {
  if (!loaded()) return false
  const rule = server === null ? undefined : ownRule(p, serverScopeOf(server))
  return sharedRules().notify_inbox(
    scope ? resolvedCode(p, scope, 0) & 3 : LEVEL_CODE.all,
    groups?.join(','),
    !!rule?.suppressEveryone,
    !!rule?.suppressRoles
  )
}

export interface BadgePlace {
  scope: NotifyScope
  pings: number
  listed?: number
  unread?: number
  mentioned?: boolean
}

// Summarize each open place once. The bell supplies 'listed', the rail uses the whole badge.
export function badgeTotals(p: NotifyPrefs, places: BadgePlace[], now: number) {
  if (!places.length || !loaded()) return { pings: 0, channels: 0, mentioned: false }
  const rows = new Float64Array(places.length * 5)
  places.forEach((row, i) => {
    rows[i * 5] = resolvedCode(p, row.scope, now)
    rows[i * 5 + 1] = row.pings
    rows[i * 5 + 2] = row.listed ?? -1
    rows[i * 5 + 3] = row.unread ?? 0
    rows[i * 5 + 4] = Number(!!row.mentioned)
  })
  const [pings, channels, mentioned] = sharedRules().notify_totals(rows)
  return { pings, channels, mentioned: !!mentioned }
}

export const badgeOf = (p: NotifyPrefs, scope: NotifyScope) =>
  loaded() && sharedRules().notify_ping_badge(resolvedCode(p, scope, 0) & 3)

// Whether a ping counts toward badges: everything except scopes set to "Nothing".
export const pingShown = (p: NotifyPrefs, scope: string, server: string | null) => {
  const s = scopeOfKey(scope, server)
  return loaded() && (s === null || badgeOf(p, s))
}

// Whether an unread scope shows its dot: hidden while muted.
export const unreadShown = (p: NotifyPrefs, scope: string, server: string | null, now: number) => {
  const s = scopeOfKey(scope, server)
  return loaded() && (s === null || !mutedOf(p, s, now))
}

// Whether a plain message (not a ping for you) toasts: only under "All messages", unmuted, and
// not while you are reading that scope at the bottom.
export const messageAlert = (rule: Resolved, watched: boolean, followsThread?: boolean) =>
  loaded() &&
  (rule.level !== 'new_posts' || followsThread === undefined) &&
  sharedRules().notify_alert(LEVEL_CODE[rule.level], rule.muted, false, watched, followsThread)

// Whether a ping toasts. Muted scopes and "Nothing" never do; the badge rule is `pingShown`.
export const pingToast = (rule: Resolved, watched = false) =>
  loaded() && sharedRules().notify_alert(LEVEL_CODE[rule.level], rule.muted, true, watched)
