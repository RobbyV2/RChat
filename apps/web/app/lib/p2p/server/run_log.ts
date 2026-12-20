import type { AutomationRan } from './triggers'
import type { ServerCtx } from './context'
import type { CardRef } from './card_posts'

// The runs this device carried out of a P2P server's automations: what each event fired and
// what came of each action here. Kept on this device only, the newest `KEPT` per automation, and
// gone when the app closes.

export interface LoggedRun extends AutomationRan {
  // When this device ran it, in ms.
  at: number
  gathered?: { key: string; count: number; ids: string[] }[]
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

export const keepRun = (cx: ServerCtx, room: string, ran: AutomationRan, cards: CardRef[] = []) => {
  const key = keyOf(room, ran.automation)
  const was = logsOf(cx).get(key) ?? NONE
  const gathered = cards.map(card => {
    const previous = was.flatMap(run => run.gathered ?? []).find(row => row.key === card.key)
    const ids = [...(previous?.ids ?? []), card.id].slice(0, card.cap)
    return { key: card.key, ids, count: card.count || (previous?.count ?? 0) + 1 }
  })
  // A card's most recent run carries its entire id list, even once old runs roll off.
  const prior = !gathered.length
    ? was
    : was.map(run => {
        if (!run.gathered) return run
        const keep = run.gathered.filter(g => !gathered.some(next => g.key === next.key))
        return { ...run, gathered: keep }
      })
  logsOf(cx).set(
    key,
    [...prior, { ...ran, at: cx.clock.now(), ...(gathered.length ? { gathered } : {}) }].slice(
      -KEPT
    )
  )
}

// The runs of automation `automation` in `room` this device made, newest first.
export const runsOf = (cx: ServerCtx, room: string, automation: string): LoggedRun[] =>
  [...(logsOf(cx).get(keyOf(room, automation)) ?? NONE)].reverse()
