import { utf8 } from './canonical'

// Moderation of a room's guests: the `guest_mod` register, one per guest id (`g`), says until
// when the guest's text is paused (`chat_until`), until when they stay out of voice
// (`voice_until`) and until when they are muted there (`muted_until`), in Unix milliseconds.
// Pausing and muting need Timeout members, keeping out of voice needs Kick. The bridges the room
// is published through enforce it, and their instance blocks the guest's session and address.

export const GUEST_MODS_KEPT = 500
export const GUEST_PAUSE_MS = 10 * 60_000
export const GUEST_VOICE_OUT_MS = 10 * 60_000
export const GUEST_MUTE_MS = 24 * 60 * 60_000
const REASON_MAX = 300

export interface GuestMod {
  g: string
  chat_until?: number
  voice_until?: number
  muted_until?: number
  reason?: string
}

type Fields = Record<string, unknown>

// A guest's id in a room: 16 lowercase hex characters, which name nobody.
export const isGuestId = (x: unknown): x is string =>
  typeof x === 'string' && /^[0-9a-f]{16}$/.test(x)

const time = (x: unknown) => x === undefined || (Number.isSafeInteger(x) && (x as number) >= 0)

// A `guest_mod` write that is read: a guest id and well-formed times and reason.
export function validGuestMod(c: Fields): boolean {
  return (
    isGuestId(c.g) &&
    utf8(JSON.stringify(c)).length <= 4096 &&
    time(c.chat_until) &&
    time(c.voice_until) &&
    time(c.muted_until) &&
    (c.reason === undefined || (typeof c.reason === 'string' && [...c.reason].length <= REASON_MAX))
  )
}

export function guestModOf(c: Fields | undefined | null): GuestMod | null {
  if (!c || !validGuestMod(c)) return null
  const { g, chat_until, voice_until, muted_until, reason } = c
  return {
    g: g as string,
    ...(chat_until !== undefined ? { chat_until: chat_until as number } : {}),
    ...(voice_until !== undefined ? { voice_until: voice_until as number } : {}),
    ...(muted_until !== undefined ? { muted_until: muted_until as number } : {}),
    ...(typeof reason === 'string' ? { reason } : {}),
  }
}

export interface GuestModWrite<T extends Fields> {
  id: string
  ts: number
  c: T
}

// The room keeps the newest records, one signed value per guest chosen first.
export function keptGuestMods<T extends Fields>(
  values: readonly GuestModWrite<T>[]
): ReadonlyMap<string, T> {
  const sorted = [...values].sort(
    (a, b) => b.ts - a.ts || (a.id < b.id ? 1 : a.id === b.id ? 0 : -1)
  )
  const kept = new Map<string, T>()
  for (const write of sorted) {
    if (typeof write.c.g !== 'string') continue
    kept.set(write.c.g, write.c)
    if (kept.size === GUEST_MODS_KEPT) break
  }
  return kept
}

// Until when guest `g`'s text is paused in the room; 0 when it is not.
export const guestPausedUntil = (
  mods: Record<string, Fields> | undefined | null,
  g: string,
  now: number
) => {
  const until = guestModOf(mods?.[g])?.chat_until ?? 0
  return until > now ? until : 0
}

// The guests of the room whose text is paused now, until when.
export const pausedGuests = (mods: Record<string, Fields> | undefined | null, now: number) =>
  Object.values(mods ?? {}).flatMap(c => {
    const m = guestModOf(c)
    return m && (m.chat_until ?? 0) > now ? [{ g: m.g, until: m.chat_until as number }] : []
  })

export const GUEST_MOD_CANT_TEXT = 'Needs the Timeout members permission'
export const GUEST_MOD_CANT_KICK = 'Needs the Kick permission'

// Until when guest `g` stays out of the room's voice, and until when it is muted there; 0 when
// it is not.
export const guestVoiceOut = (
  mods: Record<string, Fields> | undefined | null,
  g: string,
  now: number
) => {
  const until = guestModOf(mods?.[g])?.voice_until ?? 0
  return until > now ? until : 0
}

// The guests of the room kept out of voice or muted there now, until when.
export const voiceModded = (mods: Record<string, Fields> | undefined | null, now: number) =>
  Object.values(mods ?? {}).flatMap(c => {
    const m = guestModOf(c)
    if (!m) return []
    const out = (m.voice_until ?? 0) > now ? m.voice_until : undefined
    const muted = (m.muted_until ?? 0) > now ? m.muted_until : undefined
    return out || muted ? [{ g: m.g, ...(out ? { out } : {}), ...(muted ? { muted } : {}) }] : []
  })
