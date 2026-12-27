import { createFollows, supportsFollows } from './follows'
import { hostedOrigin } from './inbox/origin'
import { openHostedEventRoom } from './room_event_navigation'
import { ask, sendTo } from './asks'
import type { InboxQuery } from './api'
import { client } from './client/client'
import type { AccountSession } from './client/session'

import {
  DM_PLACE,
  FOLLOWS_INBOX,
  INSTANCE_INBOX,
  entryOf,
  type InboxAdapter,
  type InboxEntry,
  type InboxView,
} from './inbox'
import { inboxBadge, scopeOfKey, type NotifyPrefs } from './notify'
import { holderSources } from './place/holder'
import { inboxSource } from './place/inbox_source'
import { Ended } from './slices/ctx'
import { ops } from './api/gen'
import { hasBit } from './perms'
import { channelMask } from './selectors'
import type { RChatState } from './store_types'
import { ChannelPermBit, type GroupKind, type InboxItem, type InboxUntil } from './types'

export { INSTANCE_INBOX } from './inbox'

const queryOf = (view: InboxView): InboxQuery => ({
  unread: view.unread,
  kind: view.kind ?? undefined,
  server: view.place && view.place !== DM_PLACE ? view.place : undefined,
  dms: view.place === DM_PLACE,
})

const viewKey = (view: InboxView) => `${view.unread}\n${view.kind ?? ''}\n${view.place ?? ''}`

export const untilFor = (base: InboxUntil | undefined, shown: InboxEntry[]): InboxUntil => {
  const out: InboxUntil = { ...(base ?? { pings: 0, groups: 0, friends: 0 }) }
  for (const e of shown) {
    const item = e.raw as InboxItem
    if (item.source === 'ping') out.pings = Math.max(out.pings, item.id)
    else if (item.source === 'group') out.groups = Math.max(out.groups, item.id)
    else if (item.source === 'event') out.events = Math.max(out.events ?? 0, item.id)
    else if (item.source === 'friend') out.friends = Math.max(out.friends, item.id)
  }
  return out
}

// Whether an item would badge under the notification settings: not in a scope set to "Nothing",
// and for a group mention, a kind the server does not suppress. The Unread tab lists only those,
// so it agrees with the bell; All lists everything.
export const itemNotifies = (prefs: NotifyPrefs, item: InboxItem) => {
  if (item.scope === null) return true
  const groups =
    item.source === 'group'
      ? item.group_kinds?.length
        ? item.group_kinds
        : [item.kind as GroupKind]
      : undefined
  return inboxBadge(prefs, scopeOfKey(item.scope, item.server), item.server, groups)
}

// Pages read at most per load while the Unread filter leaves them empty.
const EMPTY_PAGES_MAX = 5

// The instance applies its membership, history and thread-root gates on every page. A
// member without full history can still read everything it returns since they joined.
// After losing any of those permissions, ask again before reusing a cached page.
function narrowed(s: RChatState, prev: RChatState) {
  if (prev.me?.username !== s.me?.username || prev.blocked !== s.blocked) return true
  if (
    prev.me?.servers !== s.me?.servers &&
    prev.me?.servers.some(v => !s.me?.servers.some(now => now.name === v.name))
  )
    return true
  // Closing a conversation must retire its approvals even if the same DM reopens
  // before the next match. An ID alone does not establish the recipient.
  if (s.dms !== prev.dms && prev.dms.length) {
    const open = new Map(s.dms.filter(d => !d.closed).map(d => [d.id, d.other.username]))
    if (prev.dms.some(d => !d.closed && open.get(d.id) !== d.other.username)) return true
  }
  if (s.servers === prev.servers) return false
  const guarded =
    ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory | ChannelPermBit.SendMessages
  for (const [server, before] of Object.entries(prev.servers)) {
    const after = s.servers[server]
    if (before === after) continue
    if (!after) return true
    if (
      before.channels === after.channels &&
      before.my_perms === after.my_perms &&
      before.read_only === after.read_only
    )
      continue
    if (!before.channels?.length) continue
    if (!after.channels) return true
    const channels = new Map(after.channels.map(c => [c.id, c]))
    for (const c of before.channels) {
      const next = channels.get(c.id)
      if (!next || (next.sensitive && !c.sensitive)) return true
      if (
        c.my_perms === next.my_perms &&
        before.my_perms === after.my_perms &&
        before.read_only === after.read_only &&
        c.restrict_view === next.restrict_view
      )
        continue
      const old = channelMask(prev, server, c.id)
      const now = channelMask(s, server, c.id)
      if ((old & guarded & ~now) !== 0n) return true
    }
  }
  return false
}

export function createInboxSources(acct: AccountSession) {
  const { store } = acct
  const { canView, instanceTarget } = acct.viewing
  const { live, sessionMark } = acct.lifetime
  let disposed = false
  let access = 0
  const revoked = new Set<() => void>()
  const offAccess = store.subscribe((s, prev) => {
    if (!narrowed(s, prev)) return
    access++
    follows.refresh()
    for (const listener of [...revoked]) listener()
  })
  // Home and the full panel can display the same query at different times. Carry the
  // head's bounds with its records, even through optimistic copies of an entry.
  const pages = new WeakMap<
    InboxItem,
    {
      session: ReturnType<typeof sessionMark>
      access: number
      view: string
      until?: InboxUntil
    }
  >()

  const canList = (entry: InboxEntry) => {
    const s = store.getState()
    if (
      disposed ||
      (entry.adapter !== INSTANCE_INBOX && entry.adapter !== FOLLOWS_INBOX) ||
      s.blocked[entry.actor.username] ||
      (entry.expiresAtMs !== undefined && entry.expiresAtMs <= acct.time.now())
    )
      return false
    const item = entry.raw as InboxItem
    const page = pages.get(item)
    if (entry.adapter === FOLLOWS_INBOX && (!page || item.source !== 'follow')) return false
    if (page && (page.session !== sessionMark() || page.access !== access)) return false
    if (item.scope?.startsWith('d')) {
      const dm = s.dms.find(d => d.id === Number(item.scope?.slice(1)))
      return !dm || (!dm.closed && !s.blocked[dm.other.username])
    }
    if (!item.scope?.startsWith('c')) return item.source === 'friend'
    if (!item.server || !s.me?.servers.some(v => v.name === item.server)) return false
    const id = Number(item.scope.slice(1))
    const mask = channelMask(s, item.server, id)
    return (
      hasBit(mask, ChannelPermBit.ViewChannels) &&
      (!!page || hasBit(mask, ChannelPermBit.ReadHistory))
    )
  }

  // The instance's notifications: pings, group mentions and friend pings.
  const instanceInbox: InboxAdapter = {
    id: INSTANCE_INBOX,
    origin: e => (!disposed && e.adapter === INSTANCE_INBOX ? hostedOrigin(acct, e) : null),
    prepare: async entries => {
      if (disposed) throw new Ended()
      const s = store.getState()
      const items = entries.map(e => e.raw as InboxItem)
      const servers = new Set(items.map(item => item.server).filter((v): v is string => !!v))
      const dms = items.flatMap(item =>
        item.scope?.startsWith('d') ? [Number(item.scope.slice(1))] : []
      )
      await Promise.all([
        ...[...servers].map(server => s.discoverChannels(server)),
        ...(dms.length ? [s.ensureDms(dms)] : []),
      ])
    },
    canList,
    subscribeAccess: listener => {
      revoked.add(listener)
      return () => {
        revoked.delete(listener)
      }
    },
    subscribeRows: changed => {
      let previous = access
      return store.subscribe((s, prev) => {
        if (s.eventInboxRev !== prev.eventInboxRev) changed('invalidate')
        else if (previous !== access) {
          previous = access
          changed('invalidate')
        } else if (
          s.me?.servers !== prev.me?.servers ||
          s.servers !== prev.servers ||
          s.channelLabelEpochs !== prev.channelLabelEpochs ||
          s.channelLabelEpoch !== prev.channelLabelEpoch ||
          s.blocked !== prev.blocked ||
          s.dms !== prev.dms
        )
          changed('project')
      })
    },
    canPreview: entry => {
      const item = entry.raw as InboxItem
      if (!canList(entry)) return false
      if (!item.scope?.startsWith('c'))
        return item.source === 'friend' || !!item.scope?.startsWith('d')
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
      const version = access
      let at = cursor
      let until: InboxUntil | undefined
      for (let i = 0; ; i++) {
        const following = view.kind === 'following'
        const request = following
          ? ask.call(ops.list_inbox, {
              query: { ...queryOf(view), include: 'follows', cursor: at, limit: 50 },
            })
          : ask.inbox(queryOf(view), at)
        const page = await live(sendTo(acct, request))
        if (disposed || sessionMark() !== mark || version !== access) throw new Ended()
        if (cursor === null && page.until) until ??= page.until
        if (!purpose)
          for (const server of new Set(page.items.map(item => item.server))) {
            if (server)
              void store
                .getState()
                .discoverChannels(server)
                .catch(() => {})
          }
        const prefs = store.getState().notifyPrefs
        const items = view.unread ? page.items.filter(it => itemNotifies(prefs, it)) : page.items
        if (purpose || items.length || page.next === null || i + 1 >= EMPTY_PAGES_MAX) {
          const source = {
            session: mark,
            access: version,
            view: viewKey(view),
            until: purpose ? undefined : until,
          }
          for (const item of items) pages.set(item, source)
          const adapter = following ? FOLLOWS_INBOX : INSTANCE_INBOX
          return {
            entries: items
              .filter(it => (it.source === 'follow') === following)
              .map(it => entryOf(adapter, it)),
            next: page.next,
          }
        }
        at = page.next
      }
    },
    markRead: async entry => {
      if (disposed) throw new Ended()
      const item = entry.raw as InboxItem
      const page = pages.get(item)
      if (!page || page.session !== sessionMark() || page.access !== access) throw new Ended()
      await live(
        sendTo(acct, ask.call(ops.read_item, { body: { source: item.source, id: item.id } }))
      )
    },
    markAll: async (view, shown) => {
      if (disposed) throw new Ended()
      if (!shown.length) return
      const first = pages.get(shown[0].raw as InboxItem)
      if (
        !first ||
        first.session !== sessionMark() ||
        first.access !== access ||
        first.view !== viewKey(view)
      )
        throw new Ended()
      const until = untilFor(first.until, shown)
      const q = queryOf(view)
      await live(
        sendTo(
          acct,
          ask.call(ops.read_all, {
            body: { until, kind: q.kind, server: q.server, dms: q.dms || undefined },
          })
        )
      )
    },
    open: entry => {
      if (!canList(entry)) return
      const item = entry.raw as InboxItem
      const s = store.getState()
      if (item.source === 'friend') {
        s.openFriends(item.kind === 'friend_request' ? 'pending' : 'all')
        return
      }
      if (item.source === 'event' && item.server && item.scope?.startsWith('c'))
        return openHostedEventRoom(acct, item.server, Number(item.scope.slice(1)))
      if (item.source === 'group' && item.server && item.scope?.startsWith('c')) {
        const id = Number(item.scope.slice(1))
        if (s.servers[item.server]?.channels.some(c => c.id === id && c.kind === 'voice'))
          return openHostedEventRoom(acct, item.server, id, false)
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

  const follows = createFollows(acct, instanceInbox)
  const sources = holderSources(acct, inboxSource)
  const empty: InboxAdapter[] = []
  let previous: InboxAdapter[] | undefined
  let registered: InboxAdapter[] = []
  const inboxAdapters = () => {
    if (disposed) return empty
    const holders = sources.get()
    if (!supportsFollows(store.getState())) return holders
    if (previous !== holders) {
      previous = holders
      registered = [...holders, follows.adapter]
    }
    return registered
  }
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
  const offFollows = store.subscribe((s, prev) => {
    if (supportsFollows(s) !== supportsFollows(prev)) notify()
  })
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
    follows,
    adapterOf: (id: string) => inboxAdapters().find(a => a.id === id),
    inboxAdapters,
    subscribeAdapters,
    adapterCounts,
    subscribeCounts,
    dispose() {
      disposed = true
      offAccess()
      offFollows()
      follows.dispose()
      revoked.clear()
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
