import type { Cancel, Time } from './clock'
import { deadlineList } from './deadline_list'
import {
  FOLLOWS_INBOX,
  OWN_MARK_MS,
  allRead,
  freshSource,
  hasMore,
  markedRead,
  mergeEntries,
  refreshHead,
  sourcesToLoad,
  type InboxAdapter,
  type InboxEntry,
  type InboxView,
  type SourceState,
} from './inbox'
import { fromLive, type Load } from './load'
import type { Live } from './place/live'

export interface InboxList {
  entries: InboxEntry[]
  more: boolean
  canPage: boolean
  loadingMore: boolean
  failure: unknown
}

export interface InboxLoads {
  list: Live<Load<InboxList>>
  anyUnread: Live<boolean>
  entries: Live<InboxEntry[]>
  marking: Live<boolean>
  markFailed: Live<boolean>
  adapterOf(id: string): InboxAdapter | undefined
  start(): () => void
  retry(): void
  refresh(id: string): void
  loadMore(): void
  open(entry: InboxEntry, onClose?: (jumped: boolean) => void): void | Promise<void>
  read(entry: InboxEntry): void
  canMarkAll(): boolean
  readAll(): void
  readShown(entries: InboxEntry[]): void
  markedUntil(): number
}

const EMPTY_PAGES = 3
const REFRESH_MS = 400

// The list owns a separate request and refresh lifetime per adapter. A peer's activity must
// never cause a hosted refresh, or discard an unrelated page already on its way.
export const inboxLoads = (
  time: Time,
  adapters: InboxAdapter[],
  view: InboxView,
  current: () => boolean
): InboxLoads => {
  const byId = new Map(adapters.map(a => [a.id, a]))
  const requests = new Map<string, object>()
  const pending = new Map<string, Cancel>()
  const again = new Set<string>()
  const failures = new Map<string, { error: unknown; cursor: string | null }>()
  const heard = new Set<() => void>()
  let sources: Record<string, SourceState> = Object.fromEntries(
    adapters.map(a => [a.id, freshSource()])
  )
  let shown: InboxList = {
    entries: [],
    more: hasMore(sources),
    canPage: false,
    loadingMore: false,
    failure: null,
  }
  let running = false
  let markedUntil = 0
  let marking = false
  let markFailed = false
  const live = () => running && current()
  const listed = (entry: InboxEntry) =>
    (entry.expiresAtMs === undefined || entry.expiresAtMs > time.now()) &&
    byId.get(entry.adapter)?.canList?.(entry) !== false
  const deadlines = deadlineList(time, () => {
    if (!live()) return
    put(sources)
    if (!shown.entries.length && shown.more && !shown.loadingMore) loadMore()
  })
  function put(next: Record<string, SourceState>) {
    sources = deadlines.scan(keep =>
      Object.fromEntries(
        Object.entries(next).map(([id, state]) => [
          id,
          {
            ...state,
            entries: state.entries.filter(e =>
              keep(e.expiresAtMs === undefined ? null : e.expiresAtMs / 1000)
            ),
          },
        ])
      )
    )
    const entries = mergeEntries(sources).filter(listed)
    shown = {
      entries,
      more: hasMore(sources),
      canPage: sourcesToLoad(sources).some(id => !!sources[id].next),
      loadingMore: Object.values(sources).some(s => s.loading),
      failure: failures.values().next().value?.error ?? null,
    }
    for (const changed of [...heard]) changed()
  }
  const change = (id: string, to: (prev: SourceState) => SourceState) =>
    put({ ...sources, [id]: to(sources[id]) })

  const fetchPage = (id: string, cursor: string | null, budget = EMPTY_PAGES) => {
    const adapter = byId.get(id)
    if (!live() || !adapter) return
    if (cursor === null) {
      pending.get(id)?.()
      pending.delete(id)
      again.delete(id)
    }
    const request = {}
    requests.set(id, request)
    change(id, prev => ({ ...prev, loading: true }))
    const finish = () => {
      if (!live() || requests.get(id) !== request) return false
      requests.delete(id)
      if (again.delete(id)) refresh(id)
      return true
    }
    adapter.load(view, cursor).then(
      page => {
        if (!finish()) return
        failures.delete(id)
        // A broken cursor or a page of duplicates must not start a fetch loop.
        if (cursor !== null && cursor === page.next) page = { ...page, next: null }
        change(id, prev => {
          if (cursor === null) return refreshHead(prev, page)
          const seen = new Set(prev.entries.map(e => e.key))
          return {
            entries: [...prev.entries, ...page.entries.filter(e => !seen.has(e.key))],
            next: page.next,
            done: page.next === null,
            loading: false,
            failed: false,
          }
        })
        // A hidden page can block the entire merge. Follow only that source and bound the
        // automatic work. Beyond the budget the user can ask for the next page explicitly.
        if (budget && !sources[id].entries.length && page.next) fetchPage(id, page.next, budget - 1)
      },
      (error: unknown) => {
        if (!finish()) return
        failures.set(id, { cursor, error: error ?? new Error('Could not load notifications') })
        change(id, prev => ({ ...prev, loading: false, failed: true }))
      }
    )
  }

  // Retry the exact failed page. Reloading every head can discard another source's
  // in-flight page and leaves a failed older page behind the same cursor.
  const retry = () => {
    if (!failures.size) {
      for (const a of adapters) if (sources[a.id].loading) fetchPage(a.id, null)
      return
    }
    for (const [id, { cursor }] of failures) {
      if (!requests.has(id)) fetchPage(id, cursor)
    }
  }
  const refresh = (id: string) => {
    if (!live() || !byId.has(id) || pending.has(id) || again.has(id)) return
    pending.set(
      id,
      time.after(REFRESH_MS, () => {
        pending.delete(id)
        if (requests.has(id)) again.add(id)
        else fetchPage(id, null)
      })
    )
  }
  const loadMore = () => {
    for (const id of sourcesToLoad(sources)) {
      const next = sources[id]?.next
      if (next) fetchPage(id, next)
    }
  }
  const readable = (e: InboxEntry) => {
    const adapter = byId.get(e.adapter)
    return !!adapter && listed(e) && adapter.canPreview?.(e) !== false
  }
  const canMarkAll = () =>
    !failures.size && Object.values(sources).every(s => s.entries.every(readable))
  const marked = () => {
    markedUntil = time.now() + OWN_MARK_MS
    markFailed = false
  }
  const failed = (id: string) => {
    if (!live()) return
    markFailed = true
    fetchPage(id, null)
  }

  // A local filter has no source query. Snapshot exact rows and never advance over anything
  // hidden. If access changed since painting a row, fall back to marking only accessible rows.
  const bulk = (entries: InboxEntry[], all: boolean) => {
    if (!live() || marking) return
    const visible = new Set(shown.entries)
    const selected = [...new Set(entries)].filter(e => e.unread && visible.has(e) && readable(e))
    if (!selected.length) return
    const whole = all && canMarkAll()
    marked()
    marking = true
    const affected = new Set(selected.map(e => e.adapter))
    const updated = whole
      ? allRead(sources, view.unread)
      : markedRead(sources, new Set(selected.map(e => e.key)), view.unread)
    for (const [id, s] of Object.entries(sources)) if (!affected.has(id)) updated[id] = s
    put(updated)
    void Promise.allSettled(
      adapters.map(async adapter => {
        const rows = selected.filter(e => e.adapter === adapter.id)
        if (!rows.length || !live()) return
        if (whole)
          return adapter.markAll(
            view,
            entries.filter(e => e.adapter === adapter.id)
          )
        if (adapter.markSome) return adapter.markSome(rows)
        for (const row of rows) {
          if (!live()) return
          if (readable(row)) await adapter.markRead(row)
        }
      })
    ).then(results => {
      marking = false
      if (!live()) return
      markFailed = results.some(r => r.status === 'rejected')
      for (const id of affected) fetchPage(id, null)
    })
  }
  const state: Live<InboxList> = {
    get: () => shown,
    subscribe: changed => {
      heard.add(changed)
      return () => {
        heard.delete(changed)
      }
    },
  }
  const read = (entry: InboxEntry) => {
    const adapter = byId.get(entry.adapter)
    if (!adapter || !live() || !entry.unread || !shown.entries.includes(entry) || !readable(entry))
      return
    marked()
    put(markedRead(sources, entry.key, view.unread))
    void adapter.markRead(entry).catch(() => failed(adapter.id))
  }
  return {
    list: fromLive(
      time,
      state,
      (list, make) => {
        if (list.entries.length || (running && list.canPage && !list.loadingMore))
          return make.ready(list)
        if (list.failure !== null && !list.loadingMore) return make.failed(list.failure)
        return list.loadingMore || list.more ? make.loading() : make.empty()
      },
      retry
    ),
    entries: { get: () => shown.entries, subscribe: state.subscribe },
    marking: { get: () => marking, subscribe: state.subscribe },
    markFailed: { get: () => markFailed, subscribe: state.subscribe },
    anyUnread: { get: () => shown.entries.some(e => e.unread), subscribe: state.subscribe },
    adapterOf: id => byId.get(id),
    start: () => {
      running = true
      markedUntil = 0
      const offs = adapters.map(a =>
        a.subscribeRows?.((mode = 'refresh', affected) => {
          if (!live()) return
          if (mode === 'invalidate') {
            // An edit may refer to a deeper page than the one a normal refresh replaces.
            // An in-flight page might also contain the affected notification.
            if (affected && !requests.has(a.id) && !sources[a.id].entries.some(affected)) return
            failures.delete(a.id)
            requests.delete(a.id)
            again.delete(a.id)
            change(a.id, () => ({ ...freshSource(), loading: true }))
          } else put(sources)
          if (mode !== 'project') refresh(a.id)
        })
      )
      for (const a of adapters) fetchPage(a.id, null)
      return () => {
        running = false
        for (const off of offs) off?.()
        for (const stop of pending.values()) stop()
        deadlines.clear()
        pending.clear()
        again.clear()
        requests.clear()
      }
    },
    retry,
    refresh,
    loadMore,
    open: (entry, onClose) => {
      const adapter = byId.get(entry.adapter)
      if (!adapter || !live() || !shown.entries.includes(entry) || !listed(entry)) return
      read(entry)
      onClose?.(true)
      return adapter.open(entry)
    },
    read,
    readShown: entries => bulk(entries, false),
    canMarkAll,
    // A thread watermark advances only on the Following chip or an explicit row action.
    readAll: () =>
      bulk(
        shown.entries.filter(e => view.kind === 'following' || e.adapter !== FOLLOWS_INBOX),
        true
      ),
    markedUntil: () => markedUntil,
  }
}
