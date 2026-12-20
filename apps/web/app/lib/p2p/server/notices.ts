import type { FeedbackSpan } from '../../api/gen'
import type { ServerCtx } from './context'

// Replies only this device's member sees in a P2P server: what the `notify` actions of the
// room's automations say on events about them, worked out on this device alone. Nothing is
// signed or sent, and they are gone when the app closes. At most `KEPT` per room, the newest.

export interface LocalNotice {
  id: string
  channel: string
  text: string
  spans?: FeedbackSpan[]
  // The automation's name.
  from: string
  at: number
}

export const KEPT = 100
const NONE: readonly LocalNotice[] = []

const states = new WeakMap<object, Map<string, readonly LocalNotice[]>>()

const roomsOf = (cx: ServerCtx) => {
  let rooms = states.get(cx)
  if (!rooms) {
    rooms = new Map()
    states.set(cx, rooms)
  }
  return rooms
}

// The notices of `room`, oldest first. The same list until one comes or goes.
export const noticesOf = (cx: ServerCtx, room: string): readonly LocalNotice[] =>
  roomsOf(cx).get(room) ?? NONE

// Keeps `n` once: a notice with its id already kept changes nothing.
export const keepNotice = (cx: ServerCtx, room: string, n: LocalNotice) => {
  const was = noticesOf(cx, room)
  if (was.some(x => x.id === n.id)) return
  roomsOf(cx).set(room, [...was, n].slice(-KEPT))
  cx.changed(room)
}

export const dismissNotice = (cx: ServerCtx, room: string, id: string) => {
  const was = noticesOf(cx, room)
  if (!was.some(x => x.id === id)) return
  roomsOf(cx).set(
    room,
    was.filter(x => x.id !== id)
  )
  cx.changed(room)
}
