import { SETTING_DEFAULTS as D } from './admin/rows.gen'
import type { E2eeLimits } from './api/gen'
import { DEFAULT_SHARE_CAPS, type ShareCaps } from './screen_options'
import type { InstanceInfo } from './types'
import { VOICE_USER_LIMIT_MAX } from './voice_capacity'

const MIB = 1024 * 1024

// The limits the client follows. Servers send them in `GET /api/instance`; older servers send
// fewer, and the missing ones keep the values from before servers sent them.
export interface ClientLimits {
  message_chars: number
  upload_bytes: number
  avatar_upload_bytes: number
  follows_per_channel: number
  voice_room_max: number
  reconnect_base_ms: number
  reconnect_cap_ms: number
  reconnect_floor_ms: number
  resync_jitter_ms: number
  catch_up_delay_ms: number
  // 0 means none for the last four.
  servers_per_account: number
  scheduled_per_account: number
  session_max_age_secs: number
  session_idle_secs: number
  // Seconds an uploaded file stays by default (servers may choose otherwise).
  media_retention_secs: number
  e2ee: E2eeLimits
  // What a screen share sends at most.
  screen_share: Readonly<ShareCaps>
}

// The longest text that fits the largest encrypted envelope.
const E2EE_MESSAGE_CHARS_MAX = 12_288

const DEFAULT_E2EE: Readonly<E2eeLimits> = Object.freeze({
  max_group_leaves: D.E2EE_MAX_GROUP_LEAVES,
  guests_per_group: D.E2EE_GUESTS_PER_GROUP,
  key_retention_days: D.E2EE_KEY_RETENTION_DAYS,
  devices_per_account: D.E2EE_DEVICES_PER_ACCOUNT,
  keypackages_per_device: D.E2EE_KEYPACKAGES_PER_DEVICE,
  keypackage_days: D.E2EE_KEYPACKAGE_DAYS,
  backup_max_mib: D.E2EE_BACKUP_MAX_MIB,
  small_group_leaves: D.E2EE_SMALL_GROUP_LEAVES,
  catchup_max_mib: D.E2EE_CATCHUP_MAX_MIB,
  rotations_per_day: D.E2EE_ROTATIONS_PER_DAY,
  message_chars: Math.min(D.MESSAGE_MAX_CHARS, E2EE_MESSAGE_CHARS_MAX),
})

export const DEFAULT_LIMITS: Readonly<ClientLimits> = Object.freeze({
  message_chars: D.MESSAGE_MAX_CHARS,
  upload_bytes: D.UPLOAD_MAX_MIB * MIB,
  avatar_upload_bytes: D.AVATAR_UPLOAD_MAX_MIB * MIB,
  follows_per_channel: D.FOLLOWS_PER_CHANNEL,
  voice_room_max: D.VOICE_ROOM_MAX,
  reconnect_base_ms: D.RECONNECT_BASE_MS,
  reconnect_cap_ms: D.RECONNECT_CAP_MS,
  reconnect_floor_ms: D.RECONNECT_FLOOR_MS,
  resync_jitter_ms: D.RESYNC_JITTER_MS,
  catch_up_delay_ms: D.CATCH_UP_DELAY_MS,
  servers_per_account: 0,
  scheduled_per_account: 0,
  session_max_age_secs: 0,
  session_idle_secs: 0,
  media_retention_secs: 86400,
  e2ee: DEFAULT_E2EE,
  screen_share: DEFAULT_SHARE_CAPS,
})

type NumberKey = Exclude<keyof ClientLimits, 'e2ee' | 'screen_share'>

const KEYS = (Object.keys(DEFAULT_LIMITS) as (keyof ClientLimits)[]).filter(
  (key): key is NumberKey => key !== 'e2ee' && key !== 'screen_share'
)

const E2EE_KEYS = Object.keys(DEFAULT_E2EE) as (keyof E2eeLimits)[]

const usable = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v) && v >= 0

const record = (v: unknown): Record<string, unknown> =>
  typeof v === 'object' && v !== null ? (v as Record<string, unknown>) : {}

// The encryption limits a server sent, each missing or bad one its default; encrypted text is
// at most the server's message text.
const e2eeOf = (sent: unknown, messageChars: number): E2eeLimits => {
  const from = record(sent)
  const limits = {
    ...DEFAULT_E2EE,
    message_chars: Math.min(messageChars, E2EE_MESSAGE_CHARS_MAX),
  }
  for (const key of E2EE_KEYS) {
    const v = from[key]
    if (usable(v)) limits[key] = v
  }
  return limits
}

// The share caps a server sent, each missing or bad one its default.
const shareCapsOf = (sent: unknown): Readonly<ShareCaps> => {
  const from = record(sent)
  const cap = (v: unknown, fallback: number) => (usable(v) && v >= 1 ? Math.floor(v) : fallback)
  const caps = {
    height: cap(from.max_height, DEFAULT_SHARE_CAPS.height),
    fps: cap(from.max_fps, DEFAULT_SHARE_CAPS.fps),
    kbps: cap(from.max_kbps, DEFAULT_SHARE_CAPS.kbps),
  }
  const same = (Object.keys(caps) as (keyof ShareCaps)[]).every(
    key => caps[key] === DEFAULT_SHARE_CAPS[key]
  )
  return same ? DEFAULT_SHARE_CAPS : caps
}

let last: { info: InstanceInfo | null; limits: ClientLimits } | null = null

// The same info gives the same object, so selectors can return it.
export const limitsOf = (info: InstanceInfo | null): ClientLimits => {
  if (last?.info === info) return last.limits
  const from = record(info?.limits)
  const limits = { ...DEFAULT_LIMITS }
  for (const key of KEYS) {
    const v = from[key]
    if (usable(v)) limits[key] = v
  }
  limits.e2ee = e2eeOf(from.e2ee, limits.message_chars)
  limits.screen_share = shareCapsOf(from.screen_share)
  last = { info, limits }
  return limits
}

export const tooLargeText = (bytes: number) =>
  `File exceeds ${Math.max(1, Math.round(bytes / MIB))}MB limit`

// A site with unlimited voice rooms still bounds the number stored in a channel setting.
export const voiceUserLimitMax = (info: InstanceInfo | null) =>
  Math.min(limitsOf(info).voice_room_max || VOICE_USER_LIMIT_MAX, VOICE_USER_LIMIT_MAX)
