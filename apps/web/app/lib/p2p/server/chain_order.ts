import { answer, core } from '../core_load'
import { serverWire, type EventRecord } from '../db'
import type { ServerCtx } from './context'

// The core follows content parents through seals, then the device's cprev chain to
// its preceding event of these kinds. The browser only retrieves the requested rows.
export async function orderedDeps(cx: ServerCtx, r: EventRecord, kinds: readonly string[]) {
  const start = serverWire(r).ev
  const order = new (core().ServerOrder)(
    JSON.stringify(start.prev ?? []),
    start.cprev,
    JSON.stringify(kinds)
  )
  try {
    for (let id = order.request(); id !== undefined; id = order.request()) {
      const row = await cx.db.get('events', id)
      const same = row?.room === r.room ? row : undefined
      const ev = same && serverWire(same).ev
      order.visit(
        same?.type,
        !!same && same.dev === r.dev,
        JSON.stringify(ev?.prev ?? []),
        ev?.cprev
      )
    }
  } catch (error) {
    order.free()
    throw error
  }
  return answer<string[]>(order.finish())
}
