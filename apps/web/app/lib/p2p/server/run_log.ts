import type { AutomationRan } from './triggers'
import type { ServerCtx } from './context'

// The runs this device carried out of a P2P server's automations: what each event fired and
// what came of each action here. Kept on this device only, the newest `KEPT` per automation, and
// gone when the app closes.

export interface LoggedRun extends AutomationRan {
  // When this device ran it, in ms.
  at: number
}

export const KEPT = 100
const NONE: readonly LoggedRun[] = []

const states = new WeakMap<object, Map<string, readonly LoggedRun[]>>()

const logsOf = (cx: ServerCtx) => {
  let logs = states.get(cx)
  if (!logs) {
    logs = new Map()
    states.set(cx, logs)
  }
  return logs
}

const keyOf = (room: string, automation: string) => `${room}\n${automation}`

export const keepRun = (cx: ServerCtx, room: string, ran: AutomationRan) => {
  const key = keyOf(room, ran.automation)
  const was = logsOf(cx).get(key) ?? NONE
  logsOf(cx).set(key, [...was, { ...ran, at: cx.clock.now() }].slice(-KEPT))
}

// The runs of automation `automation` in `room` this device made, newest first.
export const runsOf = (cx: ServerCtx, room: string, automation: string): LoggedRun[] =>
  [...(logsOf(cx).get(keyOf(room, automation)) ?? NONE)].reverse()
