import type { AccountSession } from './session'
import { dmPingCount, dmTile, dmsUnread, unreadMentions, serverUnread } from '../selectors'
import { dmMentioned, listedPeers } from '../p2p/alerts'
import { listedMentions, listedStore } from '../p2p/inbox_source'
import { unreadTarget } from '../unread_edges'

function identities(account: AccountSession, s = account.store.getState()) {
  return !s.guest && s.me && s.settings.p2p ? account.identities.list() : undefined
}

// Registry membership and DM totals can change without changing an account's overall ping count.
export function railActivity(
  accounts: AccountSession[],
  folded?: (account: AccountSession) => boolean
) {
  const read = (account: AccountSession) => {
    const s = account.store.getState()
    const base = dmPingCount(s)
    let pings = base
    let unread = dmsUnread(s)
    const mentions = unreadMentions(s)
    let mentioned = mentions.dm
    const servers = s.me?.servers ?? []
    const serverTarget = folded?.(account)
      ? unreadTarget(
          servers.some(v => serverUnread(s, v.name)),
          servers.some(v => mentions.servers.has(v.name))
        )
      : undefined
    const peers = (identities(account, s) ?? []).flatMap(app => {
      const state = app.useP2p.getState()
      if (state.account !== s.me?.username) return []
      const tile = dmTile(s, state)
      pings += tile.pings - base
      unread ||= tile.unread
      const peerMentions = listedMentions(app, state)
      mentioned ||=
        peerMentions.size > 0 &&
        dmMentioned(state.rooms, s.notifyPrefs, listedPeers(state.contacts), peerMentions)
      return [{ app, enabled: state.enabled, name: state.name, ik: state.ik }]
    })
    return {
      account,
      pings,
      unread,
      mentioned,
      serverTarget,
      peers,
      p2pAvailable: !s.guest && (!s.me || s.settings.p2p),
    }
  }
  let current = accounts.map(read)
  const listeners = new Set<() => void>()
  const watch = (account: AccountSession, i: number) => {
    const refresh = () => {
      const next = read(account)
      const prev = current[i]
      if (
        next.pings === prev.pings &&
        next.unread === prev.unread &&
        next.mentioned === prev.mentioned &&
        next.serverTarget === prev.serverTarget &&
        next.p2pAvailable === prev.p2pAvailable &&
        next.peers.length === prev.peers.length &&
        next.peers.every((peer, j) => {
          const last = prev.peers[j]
          return (
            peer.app === last.app &&
            peer.enabled === last.enabled &&
            peer.name === last.name &&
            peer.ik === last.ik
          )
        })
      )
        return
      current = current.slice()
      current[i] = next
      for (const notify of listeners) notify()
    }

    let bound: ReturnType<typeof identities>
    let peerOff: (() => void)[] = []
    const bind = () => {
      const apps = identities(account)
      if (apps === bound) return false
      bound = apps
      for (const off of peerOff) off()
      peerOff = (apps ?? []).flatMap(app => [
        app.useP2p.subscribe((s, prev) => {
          if (
            s.account !== prev.account ||
            s.enabled !== prev.enabled ||
            s.name !== prev.name ||
            s.ik !== prev.ik ||
            s.rooms !== prev.rooms ||
            s.contacts !== prev.contacts ||
            s.countsLoaded !== prev.countsLoaded
          )
            refresh()
        }),
        listedStore(app).subscribe((s, prev) => {
          if (s.loaded !== prev.loaded || s.mentions !== prev.mentions) refresh()
        }),
      ])
      return true
    }
    const offIdentities = account.identities.subscribe(() => {
      if (bind()) refresh()
    })
    const offAccount = account.store.subscribe((s, prev) => {
      // Ignore drafts, typing and unrelated UI state before touching any counts.
      if (
        s.reads !== prev.reads ||
        s.pings !== prev.pings ||
        s.groupPings !== prev.groupPings ||
        s.notifyPrefs !== prev.notifyPrefs ||
        s.servers !== prev.servers ||
        s.me?.servers !== prev.me?.servers ||
        s.me?.username !== prev.me?.username ||
        s.guest !== prev.guest ||
        s.settings.p2p !== prev.settings.p2p
      ) {
        bind()
        refresh()
      }
    })
    bind()
    refresh() // Catch changes between taking the snapshot and subscribing.
    return () => {
      offAccount()
      offIdentities()
      for (const off of peerOff) off()
    }
  }
  let offs: (() => void)[] = []
  return {
    snapshot: () => current,
    subscribe: (notify: () => void) => {
      const before = current
      if (!listeners.size) offs = accounts.map(watch)
      const listener = () => notify()
      listeners.add(listener)
      if (before !== current) notify()
      return () => {
        if (!listeners.delete(listener) || listeners.size) return
        for (const off of offs) off()
        offs = []
      }
    },
  }
}
