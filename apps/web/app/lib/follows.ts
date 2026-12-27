import { ask, ops, sendTo } from './asks'
import type { ThreadFollow } from './api/gen'
import type { AccountSession } from './client/session'
import type { Cancel } from './clock'
import { DM_PLACE, FOLLOWS_INBOX, type InboxAdapter, type InboxEntry } from './inbox'
import { Ended } from './slices/ctx'
import type { RChatState } from './store_types'
import type { InboxItem } from './types'

export const supportsFollows = (s: RChatState) =>
  !!s.me && !s.guest && s.instance?.features?.thread_follows === true

type Level = 'all' | 'mentions'
const hear = (listeners: Set<() => void>) => (listener: () => void) => {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

// The server owns the follows. Cache only the subscription choices for live messages.
// A follow change while paging cancels the old snapshot, including on an account switch.
export function createFollows(account: AccountSession, hosted: InboxAdapter) {
  const { store, time, lifetime } = account
  const levels = new Map<string, Map<number, Level>>()
  const pending = new Map<string, object>()
  const listeners = new Set<() => void>()
  const rows = new Set<() => void>()
  let count = 0
  let latest: number | null = null
  let timer: Cancel | undefined
  let version = 0
  let disposed = false
  const active = () => !disposed && account.mode !== 'parked' && supportsFollows(store.getState())
  const announce = () => listeners.forEach(fn => fn())
  const refresh = () => {
    if (!active() || timer) return
    timer = time.after(350, () => {
      timer = undefined
      if (!active()) return
      const signal = lifetime.sessionMark()
      const current = ++version
      void sendTo(account, ask.call(ops.forum_follows_unread, { signal }))
        .then(result => {
          if (!active() || current !== version || signal.aborted) return
          count = result.count
          latest = result.latest_at
          announce()
        })
        .catch(() => {})
    })
    rows.forEach(fn => fn())
  }
  const load = async (server: string) => {
    if (!active() || levels.has(server) || pending.has(server)) return
    const marker = {}
    pending.set(server, marker)
    const signal = lifetime.sessionMark()
    const found = new Map<number, Level>()
    const cursors = new Set<string>()
    try {
      let cursor: string | null = null
      do {
        const page: { items: ThreadFollow[]; next: string | null } = await sendTo(
          account,
          ask.call(ops.forum_follows, { query: { server, cursor }, signal })
        )
        if (!active() || pending.get(server) !== marker || signal.aborted) return
        for (const item of page.items) {
          if (item.server === server && (item.level === 'all' || item.level === 'mentions'))
            found.set(item.root_id, item.level)
        }
        if (page.next) {
          if (cursors.has(page.next) || !page.items.length) return
          cursors.add(page.next)
        }
        cursor = page.next
      } while (cursor)
      levels.set(server, found)
      announce()
    } catch {
      // A later view or message retries the lookup. Local thread rules still apply.
    } finally {
      if (pending.get(server) === marker) pending.delete(server)
    }
  }
  const changed = (server: string, root: number, level: string | null) => {
    if (!active()) return
    const known = levels.get(server)
    if (known) {
      if (level === 'all' || level === 'mentions') known.set(root, level)
      else known.delete(root)
    } else {
      pending.delete(server)
      void load(server)
    }
    announce()
    refresh()
  }
  const reset = () => {
    levels.clear()
    pending.clear()
    count = 0
    latest = null
    version++
    timer?.()
    timer = undefined
    announce()
  }
  const off = store.subscribe((s, prev) => {
    const start =
      s.me?.username !== prev.me?.username ||
      s.token !== prev.token ||
      supportsFollows(s) !== supportsFollows(prev)
    if (start) reset()
    if (!active()) return
    if (start || (s.readsReady && !prev.readsReady) || s.blocked !== prev.blocked) refresh()
    if (start || s.servers !== prev.servers) {
      for (const server of Object.keys(prev.servers)) {
        if (s.servers[server]) continue
        levels.delete(server)
        pending.delete(server)
      }
      for (const server of Object.keys(s.servers))
        if (start || !prev.servers[server]) void load(server)
    }
  })

  // Only original, readable rows can supply read scopes. An individual mark
  // stops at the reply shown, even if another arrived since the page loaded.
  const raw = (entry: InboxEntry) => {
    const item = entry.raw as InboxItem
    if (
      !active() ||
      entry.adapter !== FOLLOWS_INBOX ||
      item.source !== 'follow' ||
      !item.thread_root_id ||
      !item.message_id ||
      !hosted.canPreview?.(entry)
    )
      throw new Ended()
    return { scope: 't' + item.thread_root_id, last: item.message_id }
  }
  const markSome = async (entries: InboxEntry[]) => {
    const signal = lifetime.sessionMark()
    const unread = entries.filter(e => e.unread)
    for (let at = 0; at < unread.length; at += 200) {
      if (signal.aborted) throw new Ended()
      const scopes = unread.slice(at, at + 200).map(e => raw(e).scope)
      await sendTo(account, ask.postReadBatch(scopes))
    }
    if (!signal.aborted) refresh()
  }
  const subscribe = hear(listeners)
  const unread = () => count
  const adapter: InboxAdapter = {
    id: FOLLOWS_INBOX,
    count: unread,
    subscribe,
    subscribeAccess: hosted.subscribeAccess,
    canList: hosted.canList,
    canPreview: hosted.canPreview,
    previewTarget: hosted.previewTarget,
    subscribeRows: onChange => {
      const stop = hosted.subscribeRows?.(onChange)
      const unlisten = hear(rows)(onChange)
      return () => {
        stop?.()
        unlisten()
      }
    },
    load: async (view, cursor, purpose) => {
      if (purpose || view.place === DM_PLACE || (view.kind && view.kind !== 'following'))
        return { entries: [], next: null }
      return hosted.load({ ...view, kind: 'following' }, cursor)
    },
    markRead: async entry => {
      const signal = lifetime.sessionMark()
      const { scope, last } = raw(entry)
      await sendTo(account, ask.postRead(scope, last, false, 0))
      if (!signal.aborted) refresh()
    },
    markSome,
    markAll: (_view, entries) => markSome(entries),
    open: hosted.open,
  }
  return {
    adapter,
    subscribe,
    unread,
    refresh,
    changed,
    load,
    latest: () => latest,
    level: (server: string, root: number) => {
      const known = levels.get(server)
      return known ? (known.get(root) ?? null) : undefined
    },
    removed(server: string, root: number | null, id: number) {
      const known = levels.get(server)
      if (root === null ? known?.delete(id) : known?.has(root)) refresh()
    },
    message(server: string, channel: number, root: number | null, author: string) {
      if (!active()) return
      const s = store.getState()
      if (author === s.me?.username) {
        // The site may auto-follow an opening or an author's first reply.
        if (!s.servers[server]?.channels.some(c => c.id === channel && c.kind === 'forum')) return
        if (root && levels.get(server)?.has(root)) return
        levels.delete(server)
        pending.delete(server)
        void load(server)
        refresh()
      } else if (
        root !== null &&
        (!levels.has(server) || levels.get(server)?.get(root) === 'all')
      ) {
        void load(server)
        refresh()
      }
    },
    dispose() {
      disposed = true
      off()
      listeners.clear()
      rows.clear()
      reset()
    },
  }
}
