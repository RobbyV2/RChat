import { serverWire, type EventRecord } from '../db'
import type { ServerCtx } from './context'

// How far back an event looks on its device's chain for the device's earlier one of its kinds.
const CHAIN_LOOK = 64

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

// `r`'s parents with its device's earlier event of `kinds`.
export async function orderedDeps(cx: ServerCtx, r: EventRecord, kinds: readonly string[]) {
  const deps = serverWire(r).ev.prev ?? []
  const own = await deviceEarlier(cx, r, kinds)
  return own && !deps.includes(own) ? [...deps, own] : deps
}
