import { answer, core } from './core_load'
import { jsonText } from './canonical'
import { registerKept, registerRead } from './register_read'

// Moderation of a room's guests: the `guest_mod` register, one per guest id (`g`), says until
// when the guest's text is paused (`chat_until`), until when they stay out of voice
// (`voice_until`) and until when they are muted there (`muted_until`), in Unix milliseconds.
// Pausing and muting need Timeout members, keeping out of voice needs Kick. The bridges the room
// is published through enforce it, and their instance blocks the guest's session and address.

export const GUEST_MODS_KEPT = 500
export const GUEST_PAUSE_MS = 10 * 60_000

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

// A `guest_mod` write that is read: a guest id and well-formed times and reason.
export function validGuestMod(c: Fields): boolean {
  return registerRead('guest_mod', c).valid
}

export function guestModOf(c: Fields | undefined | null): GuestMod | null {
  return c ? registerRead<GuestMod>('guest_mod', c).read : null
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
  return registerKept('guest_mod', values)
}

type Mods = Record<string, Fields> | undefined | null
type TextPause = { g: string; until: number }
type VoiceAction = { g: string; out?: number; muted?: number }

export const GUEST_MOD_CANT_TEXT = 'Needs the Timeout members permission'
export const GUEST_MOD_CANT_KICK = 'Needs the Kick permission'

const active = <T>(rows: Fields[], now: number, voice: boolean) =>
  rows.length ? answer<T[]>(core().serverGuestStatus(jsonText(rows), now, voice)) : []

export const guestPausedUntil = (mods: Mods, g: string, now: number) =>
  mods?.[g] ? (active<TextPause>([mods[g]], now, false)[0]?.until ?? 0) : 0

export const pausedGuests = (mods: Mods, now: number) =>
  active<TextPause>(Object.values(mods ?? {}), now, false)

export const guestVoiceOut = (mods: Mods, g: string, now: number) =>
  mods?.[g] ? (active<VoiceAction>([mods[g]], now, true)[0]?.out ?? 0) : 0

export const voiceModded = (mods: Mods, now: number) =>
  active<VoiceAction>(Object.values(mods ?? {}), now, true)
