import { useEffect, useSyncExternalStore } from 'react'
import { client } from './client/client'
import { hasAccountActivity, newToChat } from './client/introduction'
import type { AccountSession } from './client/session'
import { accountBoundStore, useAccount, useStore } from './client/react'

import { create } from 'zustand'
import { readLocal } from './instances'
import {
  EMPTY_HOME,
  TIPS,
  dismissTip,
  dropRecent,
  legacyIntroKeys,
  pushP2pRecent,
  pushRecent,
  shownTips,
  unreadChannels,
  unreadRows,
  type HomePrefs,
  type UnreadRow,
  homeSetting,
} from './home'
import { dmPings } from './pings'
import type { P2pState } from './p2p/app'
import {
  badgePings,
  dmsUnread,
  previewServer,
  railOrder,
  scopeUnread,
  serverPingCount,
  serverUnread,
  type RChatState,
} from './store'
import { arr, bool, int, jsonOr, obj, str, type Schema } from './schema'
import type { Channel } from './types'

interface HomeState {
  owner: string | null
  prefs: HomePrefs
}

export interface UnreadSummary {
  servers: UnreadRow[]
  dms: { pings: number; unread: boolean }
}

const SUMMARY: Schema<UnreadSummary> = obj({
  servers: arr(obj({ name: str(), pings: int(), channels: int() })),
  dms: obj({ pings: int(), unread: bool }),
})
const NO_SUMMARY: UnreadSummary = { servers: [], dms: { pings: 0, unread: false } }

export const parseSummary = (value: string): UnreadSummary => jsonOr(value, SUMMARY, NO_SUMMARY)

const emptyHome = (): HomePrefs => ({ ...EMPTY_HOME, recents: [], tips: [] })

// The same account file also contains site and P2P notices. Those stay account-specific.
const usedHome = (prefs: HomePrefs) =>
  prefs.recents.length > 0 || TIPS.some(tip => prefs.tips.includes(tip.id))

export function createHomeStore(acct: AccountSession) {
  const { conn: home, store } = acct
  const useHome = create<HomeState>(() => ({ owner: null, prefs: emptyHome() }))

  const read = (owner: string): HomePrefs => {
    try {
      const parsed = homeSetting.read(home, owner)
      const prefs = parsed === EMPTY_HOME ? emptyHome() : parsed
      return legacyIntroKeys(owner)
        .filter(([, key]) => readLocal(home.scoped(key)) === '1')
        .reduce((p, [id]) => dismissTip(p, id), prefs)
    } catch {
      return emptyHome()
    }
  }

  const save = (prefs: HomePrefs) => {
    const { owner, prefs: before } = useHome.getState()
    if (!owner || prefs === before) return
    if (usedHome(prefs)) client.device.introduction.dismiss()
    useHome.setState({ prefs })
    homeSetting.write(home, prefs, owner)
  }

  const loadHome = (owner: string | null) => {
    const prefs = owner ? read(owner) : emptyHome()
    if (usedHome(prefs)) client.device.introduction.dismiss()
    useHome.setState({ owner, prefs })
  }

  const reloadHome = () => loadHome(useHome.getState().owner)

  const forgetRecent = (key: string) => save(dropRecent(useHome.getState().prefs, key))

  const hideTip = (id: string) => save(dismissTip(useHome.getState().prefs, id))
  const hideTips = () => {
    if (useHome.getState().owner) client.device.introduction.dismiss()
  }

  // Records the open channel or DM as the latest visit. Previewed servers are not recorded.
  const noteVisit = (s: RChatState, now = acct.time.now()) => {
    const view = s.view
    if (!view || !s.me || useHome.getState().owner !== s.me.username) return
    if (previewServer(s) !== null) return
    const names =
      view.kind === 'channel'
        ? {
            channel:
              s.servers[view.server]?.channels.find(c => c.id === view.channelId)?.name ?? null,
            serverName:
              s.me.servers.find(x => x.name === view.server)?.display_name ??
              s.servers[view.server]?.display_name ??
              null,
          }
        : { channel: null, serverName: null }
    save(pushRecent(useHome.getState().prefs, view, names, now))
  }

  // Records a P2P conversation or channel when it opens.
  const noteP2pVisit = (st: P2pState, prev: P2pState, now = acct.time.now(), local = 'main') => {
    const c = st.chat
    if (!c || (c.room === prev.chat?.room && (c.ch ?? null) === (prev.chat?.ch ?? null))) return
    const owner = store.getState().me?.username
    if (!owner || useHome.getState().owner !== owner || st.account !== owner) return
    save(pushP2pRecent(useHome.getState().prefs, c.room, c.ch ?? null, now, local))
  }

  // Keeps Home's state on the signed-in account and records every view it opens.
  let stop: (() => void) | null = null
  function startSync() {
    stop?.()
    const sync = (s: RChatState, prev: RChatState | null) => {
      const owner = s.me?.username ?? null
      if (owner !== useHome.getState().owner) loadHome(owner)
      if (
        owner &&
        !s.guest &&
        (s.me !== prev?.me || s.dms !== prev?.dms || s.tour !== prev?.tour) &&
        (s.tour || hasAccountActivity(s))
      )
        client.device.introduction.dismiss()
      if (s.view && (s.view !== prev?.view || s.me?.username !== prev?.me?.username)) noteVisit(s)
    }
    sync(store.getState(), null)
    const off = store.subscribe(sync)
    const cleanup = () => {
      off()
    }
    stop = cleanup
    return cleanup
  }

  let summaryMemo: {
    key: unknown[]
    value: string
  } | null = null
  const textScopes = new WeakMap<readonly Channel[], { next: number; scopes: Set<string> }>()

  // Only index as far as the unread channels need. A replacement list starts a new index.
  const isText = (channels: readonly Channel[], scope: string) => {
    let index = textScopes.get(channels)
    if (!index) {
      index = { next: 0, scopes: new Set() }
      textScopes.set(channels, index)
    }
    if (index.scopes.has(scope)) return true
    while (index.next < channels.length) {
      const c = channels[index.next++]
      if (c.kind !== 'text') continue
      const key = `c${c.id}`
      index.scopes.add(key)
      if (key === scope) return true
    }
    return false
  }

  // Home's unread summary as a string, so a selector can compare it cheaply; `parseSummary` reads it.
  const unreadSummaryKey = (s: RChatState): string => {
    const key = [s.reads, s.pings, s.groupPings, s.notifyPrefs, s.me?.servers, s.servers, s.layout]
    if (summaryMemo && summaryMemo.key.every((k, i) => k === key[i])) return summaryMemo.value
    const text = (scope: string) => {
      const detail = s.servers[s.reads[scope]?.server ?? '']
      return !detail || isText(detail.channels, scope)
    }
    const counts = unreadChannels(s.reads, scope => scopeUnread(s, scope) && text(scope))
    const order = s.me ? railOrder(s) : []
    const rows = unreadRows(
      order.map(name => ({
        name,
        pings: serverPingCount(s, name),
        channels: serverUnread(s, name) ? Math.max(1, counts[name] ?? 0) : 0,
      }))
    )
    const summary: UnreadSummary = {
      servers: rows,
      dms: { pings: dmPings(badgePings(s)), unread: dmsUnread(s) },
    }
    const value = JSON.stringify(summary)
    summaryMemo = { key, value }
    return value
  }

  return {
    useHome,
    startSync,
    loadHome,
    reloadHome,
    forgetRecent,
    hideTip,
    hideTips,
    noteVisit,
    noteP2pVisit,
    unreadSummaryKey,
    dispose() {
      stop?.()
      stop = null
      summaryMemo = null
      loadHome(null)
    },
  }
}
export const useHome = accountBoundStore<HomeState>(acct => acct.home.useHome)
export function useIntroduction() {
  const { owner, prefs } = useHome()
  const device = client.device.introduction
  const seen = useSyncExternalStore(device.subscribe, device.seen, device.seen)
  const eligible = useStore(
    s =>
      !seen &&
      !!owner &&
      s.me?.username === owner &&
      s.settingsLoaded &&
      s.readsReady &&
      newToChat(s)
  )
  return eligible && !usedHome(prefs) ? prefs : null
}

export function useHomeTips() {
  const prefs = useIntroduction()
  return prefs ? shownTips(prefs) : []
}

export const loadHome = (owner: string | null) => client.shown().home.loadHome(owner)
export const reloadHome = () => client.shown().home.reloadHome()
export const forgetRecent = (key: string) => client.shown().home.forgetRecent(key)
export const hideTip = (id: string) => client.shown().home.hideTip(id)
export const noteVisit = (state: RChatState, now?: number) =>
  client.shown().home.noteVisit(state, now)
export const noteP2pVisit = (state: P2pState, previous: P2pState, now?: number) =>
  client.shown().home.noteP2pVisit(state, previous, now)
export const unreadSummaryKey = (state: RChatState) => client.shown().home.unreadSummaryKey(state)
export function useHomeSync() {
  const account = useAccount()
  useEffect(() => account.home.startSync(), [account])
}
