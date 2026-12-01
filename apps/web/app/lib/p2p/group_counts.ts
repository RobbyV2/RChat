import type { P2pApp } from './app/runtime'
import type { ServerView } from './server/types'

type Store = P2pApp['useP2p']
const raw = new WeakMap<ServerView, ServerView>()
const byStore = new WeakMap<Store, ReadonlyMap<string, number>>()

// The bounded local inbox counts current role and @here mentions. Existing @everyone
// counters also follow the room’s suppression setting while their messages are retained.
export const storedView = (v: ServerView) => raw.get(v) ?? v

export function countedView(store: Store, current: ServerView): ServerView {
  const v = storedView(current)
  const delta = byStore.get(store)
  if (!delta?.size) return v
  let chans: ServerView['chans'] | undefined
  for (const [ch, c] of Object.entries(v.chans)) {
    const n = delta.get(v.id + '/' + ch) ?? 0
    if (!n) continue
    chans ??= { ...v.chans }
    chans[ch] = { ...c, pings: Math.max(0, c.pings + n) }
  }
  if (!chans) return v
  const result = { ...v, chans }
  raw.set(result, v)
  return result
}

export function setGroupCounts(store: Store, counts: ReadonlyMap<string, number>) {
  const before = byStore.get(store)
  if ((before?.size ?? 0) === counts.size && [...counts].every(([k, n]) => before?.get(k) === n))
    return
  byStore.set(store, counts)
  store.setState(s => ({
    servers: Object.fromEntries(
      Object.entries(s.servers).map(([id, v]) => [id, countedView(store, v)])
    ),
  }))
}
