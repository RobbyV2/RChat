import type { AccountSession } from './session'
import { dmPingCount, dmTile, dmsUnread, unreadMentions, serverUnread } from '../selectors'
import { dmMentioned, listedPeers } from '../p2p/alerts'
import { listedMentions, listedStore } from '../p2p/inbox_source'
import { unreadTarget } from '../unread_edges'

// Registry membership and DM totals can change without changing an account's overall ping count.
export function railActivity(
  accounts: AccountSession[],
  folded?: (account: AccountSession) => boolean
) {
  const read = () =>
    accounts.map(account => {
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
      const peers = (!s.guest && s.me && s.settings.p2p ? account.identities.list() : []).flatMap(
        app => {
          const state = app.useP2p.getState()
          if (state.account === null) return []
          const tile = dmTile(s, state)
          pings += tile.pings - base
          unread ||= tile.unread
          const peerMentions = listedMentions(app, state)
          mentioned ||=
            peerMentions.size > 0 &&
            dmMentioned(state.rooms, s.notifyPrefs, listedPeers(state.contacts), peerMentions)
          return [{ app, enabled: state.enabled, name: state.name, ik: state.ik }]
        }
      )
      return {
        account,
        pings,
        unread,
        mentioned,
        serverTarget,
        peers,
        p2pAvailable: !s.guest && (!s.me || s.settings.p2p),
      }
    })
  let current = read()
  const refresh = (notify: () => void) => {
    const next = read()
    if (
      next.every((s, i) => {
        const prev = current[i]
        return (
          s.pings === prev.pings &&
          s.unread === prev.unread &&
          s.mentioned === prev.mentioned &&
          s.serverTarget === prev.serverTarget &&
          s.p2pAvailable === prev.p2pAvailable &&
          s.peers.length === prev.peers.length &&
          s.peers.every((p, j) => {
            const last = prev.peers[j]
            return (
              p.app === last.app &&
              p.enabled === last.enabled &&
              p.name === last.name &&
              p.ik === last.ik
            )
          })
        )
      })
    )
      return
    current = next
    notify()
  }
  return {
    snapshot: () => current,
    subscribe: (notify: () => void) => {
      const change = () => refresh(notify)
      let peerOff: (() => void)[] = []
      const bind = () => {
        for (const off of peerOff) off()
        peerOff = accounts.flatMap(a =>
          a.identities
            .list()
            .flatMap(app => [app.useP2p.subscribe(change), listedStore(app).subscribe(change)])
        )
        change()
      }
      const offs = accounts.flatMap(a => [a.store.subscribe(change), a.identities.subscribe(bind)])
      bind()
      return () => {
        for (const off of [...offs, ...peerOff]) off()
      }
    },
  }
}
