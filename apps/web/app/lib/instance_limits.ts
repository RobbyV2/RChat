import { SETTING_DEFAULTS as D } from './admin/rows.gen'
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
}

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
})

const KEYS = Object.keys(DEFAULT_LIMITS) as (keyof ClientLimits)[]

const usable = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v) && v >= 0

let last: { info: InstanceInfo | null; limits: ClientLimits } | null = null

// The same info gives the same object, so selectors can return it.
export const limitsOf = (info: InstanceInfo | null): ClientLimits => {
  if (last?.info === info) return last.limits
  const sent: unknown = info?.limits
  const from = typeof sent === 'object' && sent !== null ? (sent as Record<string, unknown>) : {}
  const limits = { ...DEFAULT_LIMITS }
  for (const key of KEYS) {
    const v = from[key]
    if (usable(v)) limits[key] = v
  }
  last = { info, limits }
  return limits
}

export const tooLargeText = (bytes: number) =>
  `File exceeds ${Math.max(1, Math.round(bytes / MIB))}MB limit`

// A site with unlimited voice rooms still bounds the number stored in a channel setting.
export const voiceUserLimitMax = (info: InstanceInfo | null) =>
  Math.min(limitsOf(info).voice_room_max || VOICE_USER_LIMIT_MAX, VOICE_USER_LIMIT_MAX)
