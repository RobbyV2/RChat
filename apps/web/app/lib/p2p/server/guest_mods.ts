import {
  GUEST_MOD_CANT_KICK,
  GUEST_MOD_CANT_TEXT,
  GUEST_MUTE_MS,
  GUEST_PAUSE_MS,
  GUEST_VOICE_OUT_MS,
  guestModOf,
  isGuestId,
} from '../guest_mod'
import { can, isOwner, P } from '../state'
import type { ServerCtx } from './context'
import { ServerError } from './types'

// Moderation of a room's guests by its members, in the room's `guest_mod` register, which the
// bridges the room is published through enforce: a pause of a guest's text for ten minutes, a
// mute in voice for a day, and a disconnect from voice for ten minutes.

export async function pauseGuest(cx: ServerCtx, room: string, g: string) {
  if (!isGuestId(g)) throw new ServerError('Unknown guest')
  await cx.locked(room, async () => {
    const s = cx.sumOf(room)
    if (cx.myMembership(room) !== 'join' || !(isOwner(s, cx.me) || can(s, cx.me, P.TimeoutMembers)))
      throw new ServerError(GUEST_MOD_CANT_TEXT)
    const raw = s.guestMods[g]
    const was = guestModOf(raw)
    await cx.emitNow(room, 'guest_mod', () => ({
      ...raw,
      ...was,
      g,
      chat_until: cx.clock.now() + GUEST_PAUSE_MS,
    }))
  })
}

// Mutes guest `g` in the room's voice for everyone for a day, or ends that mute.
export async function muteVoiceGuest(cx: ServerCtx, room: string, g: string, on: boolean) {
  if (!isGuestId(g)) throw new ServerError('Unknown guest')
  await cx.locked(room, async () => {
    const s = cx.sumOf(room)
    if (cx.myMembership(room) !== 'join' || !(isOwner(s, cx.me) || can(s, cx.me, P.TimeoutMembers)))
      throw new ServerError(GUEST_MOD_CANT_TEXT)
    const raw = s.guestMods[g]
    await cx.emitNow(room, 'guest_mod', () => ({
      ...raw,
      ...guestModOf(raw),
      g,
      muted_until: on ? cx.clock.now() + GUEST_MUTE_MS : 0,
    }))
  })
}

// Takes guest `g` out of the room's voice; it stays out for ten minutes.
export async function disconnectVoiceGuest(cx: ServerCtx, room: string, g: string) {
  if (!isGuestId(g)) throw new ServerError('Unknown guest')
  await cx.locked(room, async () => {
    const s = cx.sumOf(room)
    if (cx.myMembership(room) !== 'join' || !(isOwner(s, cx.me) || can(s, cx.me, P.Kick)))
      throw new ServerError(GUEST_MOD_CANT_KICK)
    const raw = s.guestMods[g]
    await cx.emitNow(room, 'guest_mod', () => ({
      ...raw,
      ...guestModOf(raw),
      g,
      voice_until: cx.clock.now() + GUEST_VOICE_OUT_MS,
    }))
  })
}
