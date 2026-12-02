import { GUEST_MOD_CANT_TEXT, GUEST_PAUSE_MS, guestModOf, isGuestId } from '../guest_mod'
import { can, isOwner, P } from '../state'
import type { ServerCtx } from './context'
import { ServerError } from './types'

// Moderation of a room's guests by its members: a pause of a guest's text for ten minutes, in
// the room's `guest_mod` register, which the bridges the room is published through enforce.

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
