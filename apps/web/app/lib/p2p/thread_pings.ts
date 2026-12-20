import { answer, core } from './core_load'
import type { EventRecord } from './db'

// Thread pings of P2P server channels and conversations: which still count when the place is
// read, and what comes off the thread counters.

export interface ThreadPing {
  id: string
  thread: string
}

export interface LiveCheck {
  // The events of the room among `ids`.
  events: (ids: string[]) => Promise<EventRecord[]>
  // The thread a message replies in, or null.
  rootOf: (m: EventRecord) => Promise<string | null>
  // Which of `ids` show (all of them where nothing is hidden).
  shows: (ids: string[]) => Promise<Set<string>>
}

const threadRows = (pings: readonly ThreadPing[]) =>
  JSON.stringify(pings.map(p => [p.id, p.thread]))

// The pings that still count: each is about a message (a reaction's target) that is there, not
// deleted, still in the thread it pinged in, with that thread's root there; and all of them show.
export async function liveThreadPings(pings: readonly ThreadPing[], check: LiveCheck) {
  const recs = new Map<string, EventRecord>()
  for (const r of await check.events([...new Set(pings.flatMap(p => [p.id, p.thread]))]))
    recs.set(r.id, r)
  const targets = await check.events(
    [...recs.values()].flatMap(r => (r.type === 'react' && r.target ? [r.target] : []))
  )
  for (const r of targets) recs.set(r.id, r)
  const rows = [...recs.values()].map(({ id, type, target, thread, purged, redacted }) => ({
    id,
    type,
    target,
    thread,
    purged,
    redacted,
  }))
  const candidates = answer<[string, string, string][]>(
    core().threadCandidates(threadRows(pings), JSON.stringify(rows))
  )
  const about = []
  for (const candidate of candidates) {
    const [, id, root] = candidate
    const message = recs.get(id)
    if (message && (await check.rootOf(message)) === root) about.push(candidate)
  }
  const shown = await check.shows([...new Set(about.flat())])
  return new Set(
    answer<string[]>(core().liveThreadPings(JSON.stringify(about), JSON.stringify([...shown])))
  )
}

// What a read takes off the thread counters (`counts`, per root): what `live` doesn't account
// for among `pings`, the unread thread pings of the place.
export const deadCounts = (
  counts: Readonly<Record<string, number>>,
  pings: readonly ThreadPing[],
  live: ReadonlySet<string>
) => {
  return answer<Record<string, number>>(
    core().deadThreadCounts(JSON.stringify(counts), threadRows(pings), JSON.stringify([...live]))
  )
}
