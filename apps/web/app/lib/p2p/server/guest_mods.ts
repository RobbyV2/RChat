import { command } from './command'
import type { ServerCtx } from './context'

// The core checks the member's permissions and changes only the selected field of
// this guest's moderation register. Bridges enforce its deadlines independently.
async function moderate(
  cx: ServerCtx,
  room: string,
  g: string,
  action: 'pause' | 'mute' | 'unmute' | 'disconnect'
) {
  await command(
    cx,
    room,
    () => ({ op: 'guest', g, action, now: cx.clock.now() }),
    s => s.guestMods[g]
  )
}

export const pauseGuest = (cx: ServerCtx, room: string, g: string) => moderate(cx, room, g, 'pause')

export const muteVoiceGuest = (cx: ServerCtx, room: string, g: string, on: boolean) =>
  moderate(cx, room, g, on ? 'mute' : 'unmute')

export const disconnectVoiceGuest = (cx: ServerCtx, room: string, g: string) =>
  moderate(cx, room, g, 'disconnect')
