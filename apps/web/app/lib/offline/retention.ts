import { int, jsonOr, lit, obj } from '../schema'

export const MIB = 1024 * 1024
const DAY = 86_400

export interface Retention {
  v: 1
  channels: { count: number; days: number }
  servers: { count: number }
  dms: { count: number; days: number }
  media: { channelBytes: number; dmBytes: number }
  accountMessageBytes: number
  accountMediaBytes: number
}

export const DEFAULT_RETENTION: Retention = {
  v: 1,
  channels: { count: 300, days: 30 },
  servers: { count: 1500 },
  dms: { count: 2000, days: 90 },
  media: { channelBytes: MIB, dmBytes: 4 * MIB },
  accountMessageBytes: 256 * MIB,
  accountMediaBytes: 512 * MIB,
}

export const CHOICES = {
  channelCount: [0, 100, 300, 1000, 5000],
  channelDays: [7, 30, 90, 365],
  serverCount: [0, 500, 1500, 5000, Infinity],
  dmCount: [0, 500, 2000, 10_000, Infinity],
  dmDays: [30, 90, 365, Infinity],
  mediaBytes: [0, 512 * 1024, MIB, 4 * MIB, 16 * MIB],
}

const from = (options: number[]) =>
  int({ min: 0 })
    .nullable()
    .map(n => n ?? Infinity)
    .refine(n => options.includes(n), 'a retention choice')

const retention = obj({
  v: lit(1),
  channels: obj({ count: from(CHOICES.channelCount), days: from(CHOICES.channelDays) }),
  servers: obj({ count: from(CHOICES.serverCount) }),
  dms: obj({ count: from(CHOICES.dmCount), days: from(CHOICES.dmDays) }),
  media: obj({ channelBytes: from(CHOICES.mediaBytes), dmBytes: from(CHOICES.mediaBytes) }),
  accountMessageBytes: int({ min: 0 }),
  accountMediaBytes: int({ min: 0 }),
})

export function parseRetention(raw: string | null): Retention {
  return jsonOr(raw && raw.length <= 2048 ? raw : null, retention, DEFAULT_RETENTION)
}

export const retentionJson = (value: Retention) => JSON.stringify(value)

type Place = { kind: 'channel'; server: string; serverOff?: boolean } | { kind: 'dm' | 'letter' }

export type ScopeState = Place & {
  scope: string
  lastActivity: number
  lastOpened: number
  manual: boolean
  top: number
  held: number
  bytes: number
  behind: number
  autoMedia: number
  denied?: boolean
}

export type Action =
  | { kind: 'fetch'; scope: string; newest: number }
  | { kind: 'trim'; scope: string; keep: number }
  | { kind: 'release'; scope: string }
  | { kind: 'trim_media'; scope: string; keepBytes: number }

const recent = (s: ScopeState) =>
  s.kind === 'channel' ? s.lastOpened : Math.max(s.lastOpened, s.lastActivity)

export const deviceLimit = (quota: number) =>
  Math.max(0, Math.min(2048 * MIB, Math.floor(quota / 5)))

export function autoKeepsFile(kind: Place['kind'], mime: string, size: number, r: Retention) {
  const max = kind === 'channel' ? r.media.channelBytes : r.media.dmBytes
  return mime.startsWith('image/') && Number.isSafeInteger(size) && size > 0 && size <= max
}

// Windows count roots. Budget each root with its replies, and charge image bytes against
// the remaining device space too. The message budget is an estimate until the next trim.
export function plan(
  scopes: ScopeState[],
  r: Retention,
  now: number,
  options: { deviceRoom?: number; noFetch?: boolean } = {}
) {
  const actions: Action[] = []
  const serverLeft = new Map<string, number>()
  const device = options.deviceRoom ?? Infinity
  let used = 0
  let media = 0
  const kept: ScopeState[] = []
  const sorted = [...scopes].sort((a, b) => recent(b) - recent(a) || a.scope.localeCompare(b.scope))
  for (const s of sorted) {
    const scope = s.scope
    const canFetch = !s.denied && !options.noFetch && !(s.kind === 'channel' && s.serverOff)
    if (s.manual) {
      if (canFetch && s.behind > 0) actions.push({ kind: 'fetch', scope, newest: s.behind })
      continue
    }
    const window = s.kind === 'channel' ? r.channels : r.dms
    const age = recent(s)
    const inside = age > 0 && now - age <= DAY * window.days
    const per = s.top > 0 ? Math.max(1, Math.ceil(s.bytes / s.top)) : 160
    const room = Math.max(0, Math.floor((Math.min(device, r.accountMessageBytes) - used) / per))
    const left = s.kind === 'channel' ? (serverLeft.get(s.server) ?? r.servers.count) : Infinity
    const target =
      !s.denied && inside
        ? Math.min(window.count, s.top + (canFetch ? s.behind : 0), room, left)
        : 0
    if (target <= 0) {
      if (s.held || s.autoMedia) actions.push({ kind: 'release', scope })
      continue
    }
    used += target * per
    if (s.kind === 'channel') serverLeft.set(s.server, left - target)
    if (s.top > target) actions.push({ kind: 'trim', scope, keep: target })
    // A full window can still be behind. New roots replace its oldest ones.
    if (canFetch && s.behind > 0)
      actions.push({ kind: 'fetch', scope, newest: Math.min(s.behind, target) })
    if (s.autoMedia > 0) kept.push(s)
  }
  for (const s of kept) {
    const room = Math.max(0, Math.min(device - used, r.accountMediaBytes) - media)
    if (s.autoMedia > room) actions.push({ kind: 'trim_media', scope: s.scope, keepBytes: room })
    media += Math.min(room, s.autoMedia)
  }
  return { actions, autoBytes: used + media }
}
