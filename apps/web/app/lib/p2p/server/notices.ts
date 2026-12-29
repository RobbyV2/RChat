import { core, type ServerNotices } from '../core_load'
import type { Rt } from './rt'
import type { FeedbackSpan } from '../../api/gen'
import type { ServerCtx } from './context'

// Replies only this device's member sees in a P2P server: what the `notify` actions of the
// room's automations say on events about them, worked out on this device alone. Nothing is
// signed or sent, and they are gone when the app closes. At most 100 per room, the newest.

export interface LocalNotice {
  id: string
  channel: string
  text: string
  spans?: FeedbackSpan[]
  // The automation or moderator behind the reply.
  from: string
  kind?: 'warning' | 'automation'
  at: number
}

const NONE: readonly LocalNotice[] = []

// Keep the rendered array stable while the native queue is unchanged. Removing a
// room drops this projection too, even if a new copy later reuses the same id.
type View = { queue: ServerNotices; rows: readonly LocalNotice[] }
const states = new WeakMap<Rt, View>()

export const noticesOf = (cx: ServerCtx, room: string): readonly LocalNotice[] => {
  const rt = cx.rt(room)
  return rt ? (states.get(rt)?.rows ?? NONE) : NONE
}

export const keepNotice = (cx: ServerCtx, room: string, n: LocalNotice) => {
  const rt = cx.rt(room)
  if (!rt) return
  const queue = states.get(rt)?.queue ?? new (core().ServerNotices)()
  if (!queue.keep(n.id, n)) return
  states.set(rt, { queue, rows: queue.rows() })
  cx.changed(room)
}

export const dismissNotice = (cx: ServerCtx, room: string, id: string) => {
  const rt = cx.rt(room)
  if (!rt) return
  const queue = states.get(rt)?.queue
  if (!queue?.dismiss(id)) return
  states.set(rt, { queue, rows: queue.rows() })
  cx.changed(room)
}
