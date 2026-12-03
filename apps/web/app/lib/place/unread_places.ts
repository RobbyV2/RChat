import { parseSummary } from '../home_store'
import { unnamed, type Label } from '../names'
import { p2pUnread } from '../p2p/alerts'
import { dmsMarkTargets } from '../selectors'
import { defineHolderFeature } from './holder'
import { built, type Live } from './live'
import { HostedServer, P2pRoom } from './place'

export interface UnreadPlacesState {
  // False until the holder knows what is unread.
  ready: boolean
  // The holder's conversations, taken together.
  direct: { unread: boolean; pings: number }
  // Its servers with something unread: their pings, and how many channels are unread.
  servers: readonly { place: HostedServer | P2pRoom; pings: number; channels: number }[]
}

// The holder's conversations as one row of a list of places.
export interface DirectRow {
  key: string
  name: string
  // What its mark-as-read control is called.
  markLabel: Label
  // They live on the devices of the people in them.
  peer: boolean
  open: () => void
  // What marking them read would mark now.
  read: () => string[]
  markRead: () => void
}

export interface UnreadPlaces {
  state: Live<UnreadPlacesState>
  direct: DirectRow
  // Marks everything the holder has unread as read, after asking.
  markAll: () => void
}

// What is unread across a holder's places: an account's servers and DMs, or an identity's rooms
// and conversations.
export const unreadPlaces = defineHolderFeature<UnreadPlaces>('unreadPlaces', {
  hostedAccount: ({ account }) => {
    const { store } = account
    const at = (initial: boolean) =>
      built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          return [account.home.unreadSummaryKey(s), s.readsReady] as const
        },
        ([key, ready]): UnreadPlacesState => {
          const summary = parseSummary(key)
          return {
            ready,
            direct: summary.dms,
            servers: summary.servers.map(r => ({
              place: HostedServer.open(account, r.name),
              pings: r.pings,
              channels: r.channels,
            })),
          }
        }
      )
    return {
      state: { get: at(false), initial: at(true), subscribe: changed => store.subscribe(changed) },
      direct: {
        key: 'dms',
        name: 'Direct messages',
        markLabel: unnamed('Mark direct messages as read'),
        peer: false,
        open: () => store.getState().openLastDm(),
        read: () => dmsMarkTargets(store.getState()),
        markRead: () => void store.getState().markDmsRead(),
      },
      markAll: () => store.getState().askMarkAllRead(),
    }
  },
  p2pIdentity: ({ app, account }) => {
    const { useP2p, p2p, p2pDm } = app
    const { store } = account
    const at = (initial: boolean) =>
      built(
        () => {
          const p = initial ? useP2p.getInitialState() : useP2p.getState()
          const s = initial ? store.getInitialState() : store.getState()
          return [p.servers, p.rooms, p.contacts, s.notifyPrefs] as const
        },
        ([servers, rooms, contacts, prefs]): UnreadPlacesState => {
          const unread = p2pUnread({ servers, rooms, contacts }, prefs, account.time.now())
          return {
            ready: true,
            direct: unread.dms,
            servers: unread.servers.map(r => ({
              place: P2pRoom.open(app, r.v.id),
              pings: r.pings,
              channels: r.channels,
            })),
          }
        }
      )
    return {
      state: {
        get: at(false),
        initial: at(true),
        subscribe: changed => {
          const stops = [useP2p.subscribe(changed), store.subscribe(changed)]
          return () => stops.forEach(stop => stop())
        },
      },
      direct: {
        key: 'p2p_dms',
        name: 'P2P direct messages',
        markLabel: unnamed('Mark P2P direct messages as read'),
        peer: true,
        open: () => p2p.openHome(),
        read: () => ['p2p_dms'],
        markRead: () => void p2pDm.markAllRead(),
      },
      markAll: () => {
        const extra = app.p2pMarkAll()
        if (extra.pending)
          store.getState().askConfirm({
            title: 'Mark all as read?',
            body: 'Mark this identity’s unread messages as read.',
            confirm: 'Mark read',
            action: extra.mark,
          })
      },
    }
  },
})
