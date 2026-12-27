import type { GetState, SetState } from '../slices/ctx'
import type { Message } from '../types'
import { threadKey, viewKey } from '../view'
import { mergeSorted, trimWindow, WINDOW_MAX } from '../window'

type History = {
  get: GetState
  set: SetState
  active(): boolean
  visible(server: string, channel: number): boolean
  fetchPage(key: string, page: { before?: number }): Promise<Message[]>
  pageSize: number
  generation(key: string): number | undefined
  loading(key: string): boolean
  newHistory(key: string): void
  historyRows(messages: Message[]): Message[]
  loadedPage(messages: Message[]): void
  askP2p(messages: Message[]): void
  unreads(): Promise<void>
  pins(key: string): void
  retry(): void
}

// Rebuild the visible window backwards by message id. Reading only the
// newest page would leave a hole after a long outage, while only asking for
// newer ids would miss edits and deletions inside the old window.
async function recoverWindow(h: History, key: string, current: () => boolean) {
  const initial = h.get().messages[key]
  const generation = h.generation(key)
  const live = () => current() && generation === h.generation(key) && !h.loading(key)
  if (!initial || !live()) return
  const beforeRead = new Map(initial.map(m => [m.id, m]))
  const first = initial[0]?.id
  let rows: Message[] = []
  let more = true
  let cursor: number | undefined
  while (live()) {
    const page = await h.fetchPage(key, cursor === undefined ? {} : { before: cursor })
    if (!live()) return
    rows = mergeSorted(rows, page)
    more = page.length >= h.pageSize
    if (!more || !rows.length || rows.length >= WINDOW_MAX || (first && rows[0].id <= first)) break
    if (cursor !== undefined && rows[0].id >= cursor) throw new Error('History did not advance')
    cursor = rows[0].id
  }
  if (!live()) return
  const held = h.get().messages[key]
  if (!held) return
  const remaining = new Set(held.map(m => m.id))
  // Never overwrite a delivery that raced the HTTP response. A message
  // absent from an authoritative range may have been deleted during the gap.
  const returned = new Set(rows.map(m => m.id))
  const arrivals = held.filter(
    m => !beforeRead.has(m.id) || (returned.has(m.id) && beforeRead.get(m.id) !== m)
  )
  const merged = mergeSorted(
    rows.filter(m => !beforeRead.has(m.id) || remaining.has(m.id)),
    arrivals
  )
  const { list, trimmed } = trimWindow(h.historyRows(merged), 'newest')
  h.newHistory(key)
  h.set(s => ({
    messages: { ...s.messages, [key]: list },
    older: { ...s.older, [key]: { more: more || trimmed, loading: false } },
  }))
  h.loadedPage(list)
  h.askP2p(list)
}

// A burst of move notices or replay refusals needs one unread refresh and
// only the current server's open channel and thread. Closed channels are
// fetched normally on entry. Never move a user reading older history.
export function groupRecovery(h: History) {
  const pending = new Set<string>()
  let running = false
  const drain = async () => {
    while (h.active() && pending.size) {
      const { view, panel, pins } = h.get()
      const affected = view?.kind === 'channel' && pending.has(view.server)
      pending.clear()
      const updates: Promise<void>[] = [h.unreads()]
      if (affected) {
        const channel = viewKey(view)
        const current = () =>
          h.active() && h.get().view === view && h.visible(view.server, view.channelId)
        if (pins?.key === channel && current()) h.pins(channel)
        updates.push(recoverWindow(h, channel, current))
        if (panel?.kind === 'thread' && panel.root.channel_id === view.channelId) {
          updates.push(
            recoverWindow(h, threadKey(panel.root.id), () => {
              const now = h.get().panel
              return current() && now?.kind === 'thread' && now.root.id === panel.root.id
            })
          )
        }
      }
      const results = await Promise.allSettled(updates)
      if (h.active() && results.some(result => result.status === 'rejected')) h.retry()
    }
  }
  const schedule = () => {
    if (running || !pending.size || !h.active()) return
    running = true
    void Promise.resolve()
      .then(drain)
      .catch(() => {
        if (h.active()) h.retry()
      })
      .finally(() => {
        running = false
        schedule()
      })
  }
  return (servers: string[]) => {
    for (const name of servers) pending.add(name)
    schedule()
  }
}
