import { hostedOrigin } from './inbox/origin'
import { ask, sendTo } from './asks'
import type { InboxQuery } from './api'
import { client } from './client/client'
import type { AccountSession } from './client/session'

import { DM_PLACE, entryOf, type InboxAdapter, type InboxEntry, type InboxView } from './inbox'
import { groupKindsShown, pingShown, type NotifyPrefs } from './notify'
import { holderSources } from './place/holder'
import { inboxSource } from './place/inbox_source'
import { Ended } from './slices/ctx'
import { hasBit } from './perms'
import { channelMask } from './selectors'
import { ChannelPermBit, type GroupKind, type InboxItem, type InboxUntil } from './types'

export const INSTANCE_INBOX = 'instance'

const queryOf = (view: InboxView): InboxQuery => ({
  unread: view.unread,
  kind: view.kind ?? undefined,
  server: view.place && view.place !== DM_PLACE ? view.place : undefined,
  dms: view.place === DM_PLACE,
})

const viewKey = (view: InboxView) => `${view.unread}\n${view.kind ?? ''}\n${view.place ?? ''}`

export const untilFor = (base: InboxUntil | undefined, shown: InboxEntry[]): InboxUntil => {
  const out = { ...(base ?? { pings: 0, groups: 0, friends: 0 }) }
  for (const e of shown) {
    const item = e.raw as InboxItem
    if (item.source === 'ping') out.pings = Math.max(out.pings, item.id)
    else if (item.source === 'group') out.groups = Math.max(out.groups, item.id)
    else out.friends = Math.max(out.friends, item.id)
  }
  return out
}

// Whether an item would badge under the notification settings: not in a scope set to "Nothing",
// and for a group mention, a kind the server does not suppress. The Unread tab lists only those,
// so it agrees with the bell; All lists everything.
export const itemNotifies = (prefs: NotifyPrefs, item: InboxItem) => {
  if (item.scope === null) return true
  if (!pingShown(prefs, item.scope, item.server)) return false
  if (item.source !== 'group') return true
  const kinds = item.group_kinds?.length ? item.group_kinds : [item.kind as GroupKind]
  return groupKindsShown(prefs, item.server, kinds).length > 0
}

// Pages read at most per load while the Unread filter leaves them empty.
const EMPTY_PAGES_MAX = 5

export function createInboxSources(acct: AccountSession) {
  const { store } = acct
  const { canView, instanceTarget } = acct.viewing
  const { live, sessionMark } = acct.lifetime
  let disposed = false
  // Home and the full panel can display the same query at different times. Carry the
  // head's bounds with its records, even through optimistic copies of an entry.
  const pages = new WeakMap<InboxItem, {
    session: ReturnType<typeof sessionMark>
    view: string
    until?: InboxUntil
  }>()

  const canList = (entry: InboxEntry) => {
    const s = store.getState()
    if (disposed || entry.adapter !== INSTANCE_INBOX || s.blocked[entry.actor.username]) return false
    const item = entry.raw as InboxItem
    if (item.scope?.startsWith('d')) {
      const dm = s.dms.find(d => d.id === Number(item.scope?.slice(1)))
      return !dm || (!dm.closed && !s.blocked[dm.other.username])
    }
    if (!item.scope?.startsWith('c')) return item.source === 'friend'
    if (!item.server || !s.me?.servers.some(v => v.name === item.server)) return false
    const id = Number(item.scope.slice(1))
    const mask = channelMask(s, item.server, id)
    return hasBit(mask, ChannelPermBit.ViewChannels) && hasBit(mask, ChannelPermBit.ReadHistory)
  }

  // The instance's notifications: pings, group mentions and friend pings.
  const instanceInbox: InboxAdapter = {
    id: INSTANCE_INBOX,
    origin: e => !disposed && e.adapter === INSTANCE_INBOX ? hostedOrigin(acct, e) : null,
    prepare: async entries => {
      if (disposed) throw new Ended()
      const s = store.getState()
      const items = entries.map(e => e.raw as InboxItem)
      const servers = new Set(items.map(item => item.server).filter((v): v is string => !!v))
      const dms = items.flatMap(item => item.scope?.startsWith('d') ? [Number(item.scope.slice(1))] : [])
      await Promise.all([
        ...[...servers].map(server => s.discoverChannels(server)),
        ...(dms.length ? [s.ensureDms(dms)] : []),
      ])
    },
    canList,
    subscribeRows: changed => store.subscribe((s, prev) => {
      if (s.me?.servers !== prev.me?.servers || s.servers !== prev.servers ||
          s.blocked !== prev.blocked || s.dms !== prev.dms) changed(false)
    }),
    canPreview: entry => {
      const item = entry.raw as InboxItem
      if (!canList(entry)) return false
      if (!item.scope?.startsWith('c')) return item.source === 'friend' || !!item.scope?.startsWith('d')
      if (!item.server) return false
      const t = instanceTarget(store.getState(), item.server, Number(item.scope.slice(1)))
      return !!t && !!canView(t)
    },
    previewTarget: entry => {
      const item = entry.raw as InboxItem
      if (!item.server || !item.scope?.startsWith('c')) return null
      return instanceTarget(store.getState(), item.server, Number(item.scope.slice(1)))
    },
    load: async (view, cursor, purpose) => {
      if (disposed) throw new Ended()
      const mark = sessionMark()
      let at = cursor
      let until: InboxUntil | undefined
      for (let i = 0; ; i++) {
        const page = await live(sendTo(acct, ask.inbox(queryOf(view), at)))
        if (disposed || sessionMark() !== mark) throw new Ended()
        if (cursor === null && page.until) until ??= page.until
        if (!purpose) for (const server of new Set(page.items.map(item => item.server))) {
          if (server)
            void store
              .getState()
              .discoverChannels(server)
              .catch(() => {})
        }
        const prefs = store.getState().notifyPrefs
        const items = view.unread ? page.items.filter(it => itemNotifies(prefs, it)) : page.items
        if (purpose || items.length || page.next === null || i + 1 >= EMPTY_PAGES_MAX) {
          const source = { session: mark, view: viewKey(view), until }
          if (!purpose) for (const item of items) pages.set(item, source)
          return { entries: items.map(it => entryOf(INSTANCE_INBOX, it)), next: page.next }
        }
        at = page.next
      }
    },
    markRead: async entry => {
      if (disposed) throw new Ended()
      const item = entry.raw as InboxItem
      await live(sendTo(acct, ask.inboxRead(item.source, item.id)))
    },
    markAll: async (view, shown) => {
      if (disposed) throw new Ended()
      if (!shown.length) return
      const first = pages.get(shown[0].raw as InboxItem)
      if (!first || first.session !== sessionMark() || first.view !== viewKey(view)) throw new Ended()
      const until = untilFor(first.until, shown)
      await live(sendTo(acct, ask.inboxReadAll(until, queryOf(view))))
    },
    open: entry => {
      if (!canList(entry)) return
      const item = entry.raw as InboxItem
      const s = store.getState()
      if (item.source === 'friend') {
        s.openFriends(item.kind === 'friend_request' ? 'pending' : 'all')
        return
      }
      if (item.scope === null || item.message_id === null) return
      return s.openPing({
        id: item.id,
        kind: 'mention',
        scope: item.scope,
        server: item.server,
        message_id: item.message_id,
        thread_root_id: item.thread_root_id,
        actor: item.actor,
        emoji: item.emoji,
        excerpt: '',
        created_at: item.created_at,
      })
    },
  }

  const sources = holderSources(acct, inboxSource)
  const empty: InboxAdapter[] = []
  const inboxAdapters = () => (disposed ? empty : sources.get())
  const listeners = new Set<() => void>()
  const subscribeAdapters = (listener: () => void) => {
    if (disposed) return () => {}
    let before = inboxAdapters()
    const changed = () => {
      const next = inboxAdapters()
      if (next === before) return
      before = next
      listener()
    }
    listeners.add(changed)
    return () => {
      listeners.delete(changed)
    }
  }
  const notify = () => {
    for (const changed of listeners) changed()
  }
  const offIdentities = sources.subscribe(notify)
  const adapterCounts = () => inboxAdapters().reduce((total, a) => total + (a.count?.() ?? 0), 0)
  const subscribeCounts = (listener: () => void) => {
    const subscribe = () =>
      inboxAdapters().flatMap(a => (a.subscribe ? [a.subscribe(listener)] : []))
    let offs = subscribe()
    const offRegistry = subscribeAdapters(() => {
      offs.forEach(off => off())
      offs = subscribe()
      listener()
    })
    return () => {
      offRegistry()
      offs.forEach(off => off())
    }
  }

  return {
    instanceInbox,
    adapterOf: (id: string) => inboxAdapters().find(a => a.id === id),
    inboxAdapters,
    subscribeAdapters,
    adapterCounts,
    subscribeCounts,
    dispose() {
      disposed = true
      offIdentities()
      notify()
      listeners.clear()
    },
  }
}
export const instanceInbox: InboxAdapter = {
  id: INSTANCE_INBOX,
  load: (...args) => client.shown().inbox.instanceInbox.load(...args),
  markAll: (...args) => client.shown().inbox.instanceInbox.markAll(...args),
  markRead: (...args) => client.shown().inbox.instanceInbox.markRead(...args),
  open: (...args) => client.shown().inbox.instanceInbox.open(...args),
  canList: entry => client.shown().inbox.instanceInbox.canList!(entry),
  canPreview: entry => client.shown().inbox.instanceInbox.canPreview!(entry),
  previewTarget: entry => client.shown().inbox.instanceInbox.previewTarget!(entry),
}
