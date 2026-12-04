import { serverWire, type EventRecord } from '../db'
import { SEAL } from '../event_v2'
import type { ServerCtx } from './context'

// How far back an event looks on its device's chain for the device's earlier one of its kinds.
const CHAIN_LOOK = 64
// How many seals deep, and through how many events, a reader looks through an event's parents.
const SEAL_LOOK = 16
const SEAL_VISITS = 256

// `r`'s parents, each seal among them read as the parents it has: a seal follows its device's
// content within seconds, and stands between nothing a reader orders by parents. Past the limits
// the events are kept as they are.
export async function parentsPastSeals(cx: ServerCtx, r: EventRecord): Promise<string[]> {
  const out = new Set<string>()
  const seen = new Set<string>()
  let visits = 0
  let todo = serverWire(r).ev.prev ?? []
  for (let n = 0; todo.length && n < SEAL_LOOK; n++) {
    const next: string[] = []
    for (const id of todo) {
      if (seen.has(id)) continue
      seen.add(id)
      const x = visits++ < SEAL_VISITS ? await cx.db.get('events', id) : undefined
      if (x?.room === r.room && x.type === SEAL) next.push(...(serverWire(x).ev.prev ?? []))
      else out.add(id)
    }
    todo = next
  }
  for (const id of todo) if (!seen.has(id)) out.add(id)
  return [...out]
}

// The device's event of `kinds` before `r` on its `cprev` chain, past its other content
// (messages, seals): what `r` comes after on its own device, whatever the device posted between.
// Readers that order a few kinds by their parents (`prev`) add it, so content of other kinds in
// between doesn't make two of a device's events look concurrent.
export async function deviceEarlier(
  cx: ServerCtx,
  r: EventRecord,
  kinds: readonly string[]
): Promise<string | null> {
  let id = serverWire(r).ev.cprev
  for (let n = 0; id !== undefined && n < CHAIN_LOOK; n++) {
    const x = await cx.db.get('events', id)
    if (!x || x.room !== r.room || x.dev !== r.dev) return null
    if (kinds.includes(x.type)) return x.id
    id = serverWire(x).ev.cprev
  }
  return null
}

// `r`'s parents past seals, with its device's earlier event of `kinds`.
export async function orderedDeps(cx: ServerCtx, r: EventRecord, kinds: readonly string[]) {
  const deps = await parentsPastSeals(cx, r)
  const own = await deviceEarlier(cx, r, kinds)
  return own && !deps.includes(own) ? [...deps, own] : deps
}
