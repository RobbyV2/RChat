import {
  p2pName,
  personCalled,
  roomName,
  serverCalled,
  serverName,
  unnamed,
  type Label,
  type NameValue,
} from '../names'
import { badgeOf, mutedOf, type NotifyScope } from '../notify'
import { serverPings as roomPings, serverUnread as roomUnread } from '../p2p/alerts'
import { displayName } from '../p2p/contacts'
import type { P2pPic } from '../p2p/pictures'
import { hex } from '../p2p/roles'
import { ownsP2pServer } from '../p2p/server/types'
import { asAccount, type Person } from '../people'
import type { ServerIconKind } from '../server_about'
import {
  scopeMarkTargets,
  scopePingCount,
  scopeUnread,
  serverPingCount,
  serversMarkTargets,
  serverUnread,
} from '../selectors'
import { defineFeature } from './feature'
import { built, type Live } from './live'
import type { HostedDm, HostedServer, P2pDm, P2pRoom } from './place'

// What leads a row: a person, a channel's sign, or a server's picture.
export type RowFace =
  | { kind: 'account'; user: Person }
  | { kind: 'key'; ik: string }
  | { kind: 'channel'; voice: boolean }
  | { kind: 'server'; server: string; display: string }
  | {
      kind: 'room'
      id: string
      name: string
      pic: P2pPic | undefined
      icon: ServerIconKind
      color: string | undefined
      own: boolean
    }
  | { kind: 'none' }

// A place, or one channel of it, as a list of places shows it.
export interface PlaceRowState {
  face: RowFace
  // A name the display filter treats as a name, or a channel's text (the reader's own in their
  // own place).
  label: { kind: 'name'; of: NameValue } | { kind: 'channel'; text: string; own: boolean }
  // The line under it: the server a channel is in, or what kind of conversation it is.
  where: NameValue | string
  // What a tooltip calls the row when names are covered.
  generic: Label
  // The place lives on its members' devices.
  peer: boolean
  unread: boolean
  pings: number
}

// The names a list kept from the last visit, shown until the place is loaded.
export interface SeenNames {
  channel: string | null
  server: string | null
}

export interface PlaceRow {
  // The place itself (`channel` null), or one channel of a server by its key.
  row: (channel: string | null, seen?: SeenNames) => Live<PlaceRowState>
  open: (channel: string | null) => void
  // What marking the row read would mark now.
  read: (channel: string | null) => string[]
  markRead: (channel: string | null) => void
}

// One live row per channel key, so a row keeps its value while nothing it reads changes.
const perChannel = (make: (channel: string | null, seen?: SeenNames) => Live<PlaceRowState>) => {
  const rows = new Map<string, Live<PlaceRowState>>()
  return (channel: string | null, seen?: SeenNames) => {
    const key = JSON.stringify([channel, seen?.channel ?? null, seen?.server ?? null])
    let known = rows.get(key)
    if (!known) {
      if (rows.size >= 200) rows.clear()
      known = make(channel, seen)
      rows.set(key, known)
    }
    return known
  }
}

const hostedServer = ({ account, server }: HostedServer): PlaceRow => {
  const { store } = account
  type State = ReturnType<typeof store.getState>
  const now = (initial: boolean): State => (initial ? store.getInitialState() : store.getState())
  const scopeOf = (channel: string) => `c${channel}`
  const own = (s: State) => {
    const creator =
      s.me?.servers.find(x => x.name === server)?.creator ?? s.servers[server]?.creator
    return !!s.me && creator === s.me.username
  }
  const display = (s: State, seen?: SeenNames) =>
    s.me?.servers.find(x => x.name === server)?.display_name ??
    s.servers[server]?.display_name ??
    seen?.server ??
    server
  const row = perChannel((channel, seen) => {
    const at = (initial: boolean) =>
      built(
        () => {
          const s = now(initial)
          const c =
            channel === null
              ? undefined
              : s.servers[server]?.channels.find(x => String(x.id) === channel)
          return [
            display(s, seen),
            own(s),
            c?.name ?? seen?.channel ?? '',
            c?.kind === 'voice',
            channel === null ? serverUnread(s, server) : scopeUnread(s, scopeOf(channel)),
            channel === null ? serverPingCount(s, server) : scopePingCount(s, scopeOf(channel)),
          ] as const
        },
        ([shown, mine, name, voice, unread, pings]): PlaceRowState =>
          channel === null
            ? {
                face: { kind: 'server', server, display: shown },
                label: { kind: 'name', of: serverName({ name: server, display_name: shown }) },
                where: '',
                generic: unnamed('this server'),
                peer: false,
                unread,
                pings,
              }
            : {
                face: { kind: 'channel', voice },
                label: { kind: 'channel', text: name, own: mine },
                where: serverCalled(shown, mine),
                generic: unnamed('Channel'),
                peer: false,
                unread,
                pings,
              }
      )
    return { get: at(false), initial: at(true), subscribe: changed => store.subscribe(changed) }
  })
  return {
    row,
    open: channel => {
      const s = store.getState()
      void (channel === null ? s.openServer(server) : s.openServer(server, Number(channel)))
    },
    read: channel => {
      const s = store.getState()
      return channel === null
        ? serversMarkTargets(s, [server])
        : scopeMarkTargets(s, scopeOf(channel))
    },
    markRead: channel => {
      const s = store.getState()
      void (channel === null ? s.markServerRead(server) : s.markScopesRead([scopeOf(channel)]))
    },
  }
}

const hostedDm = ({ account, dmId }: HostedDm): PlaceRow => {
  const { store } = account
  const scope = `d${dmId}`
  const at = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          s.dms.find(d => d.id === dmId),
          scopeUnread(s, scope),
          scopePingCount(s, scope),
        ] as const
      },
      ([dm, unread, pings]): PlaceRowState => ({
        face: dm ? { kind: 'account', user: asAccount(dm.other, 'dm') } : { kind: 'none' },
        label: {
          kind: 'name',
          of: personCalled(dm?.other.display_name ?? '', null, dm?.is_self === true),
        },
        where: dm?.is_self ? 'Notes to yourself' : 'Direct message',
        generic: unnamed('Direct message'),
        peer: false,
        unread,
        pings,
      })
    )
  const live: Live<PlaceRowState> = {
    get: at(false),
    initial: at(true),
    subscribe: changed => store.subscribe(changed),
  }
  return {
    row: () => live,
    open: () => void store.getState().openDm(dmId),
    read: () => scopeMarkTargets(store.getState(), scope),
    markRead: () => void store.getState().markScopesRead([scope]),
  }
}

const peerRoom = ({ app, account, room }: P2pRoom): PlaceRow => {
  const { useP2p, p2pServer, p2pDm } = app
  const { store } = account
  const subscribe = (changed: () => void) => {
    const stops = [useP2p.subscribe(changed), store.subscribe(changed)]
    return () => stops.forEach(stop => stop())
  }
  // What is unread in a channel, or in the room, under the reader's notification choices.
  const counted = (channel: string | null, initial = false) => {
    const p = initial ? useP2p.getInitialState() : useP2p.getState()
    const prefs = (initial ? store.getInitialState() : store.getState()).notifyPrefs
    const v = p.servers[room]
    const now = account.time.now()
    if (channel === null)
      return v
        ? { pings: roomPings(v, prefs), unread: roomUnread(v, prefs, now) }
        : { pings: 0, unread: false }
    const counts = v?.chans[channel]
    const scope: NotifyScope = { kind: 'p2pc', room, ch: channel }
    return {
      pings: counts && badgeOf(prefs, scope) ? counts.pings : 0,
      unread: !!counts?.unread && !mutedOf(prefs, scope, now),
    }
  }
  const row = perChannel(channel => {
    const at = (initial: boolean) =>
      built(
        () => {
          const p = initial ? useP2p.getInitialState() : useP2p.getState()
          const v = p.servers[room]
          const c = channel === null ? undefined : v?.channels.find(x => x.id === channel)
          const { unread, pings } = counted(channel, initial)
          return [
            v?.name ?? '',
            ownsP2pServer(v, p.me),
            c?.name ?? '',
            c?.kind === 'voice',
            unread,
            pings,
            v?.about.pic,
            v?.about.icon,
            v ? hex(v.color) : undefined,
          ] as const
        },
        ([name, mine, text, voice, unread, pings, pic, icon, color]): PlaceRowState =>
          channel === null
            ? {
                face: icon
                  ? { kind: 'room', id: room, name, pic, icon, color, own: mine }
                  : { kind: 'none' },
                label: { kind: 'name', of: roomName(name, mine) },
                where: '',
                generic: unnamed('this server'),
                peer: true,
                unread,
                pings,
              }
            : {
                face: { kind: 'channel', voice },
                label: { kind: 'channel', text, own: mine },
                where: roomName(name, mine),
                generic: unnamed('Channel'),
                peer: true,
                unread,
                pings,
              }
      )
    return { get: at(false), initial: at(true), subscribe }
  })
  return {
    row,
    open: channel => void (channel === null ? p2pServer.open(room) : p2pServer.open(room, channel)),
    read: channel => {
      const { unread, pings } = counted(channel)
      if (channel === null) return [room]
      return unread || pings ? [`${room}/${channel}`] : []
    },
    markRead: channel =>
      void (channel === null ? p2pServer.markAllRead(room) : p2pDm.markRead(`${room}/${channel}`)),
  }
}

const peerDm = ({ app, account, room }: P2pDm): PlaceRow => {
  const { useP2p, p2p, p2pDm } = app
  const { store } = account
  const scope: NotifyScope = { kind: 'p2p', room }
  const contact = (p: ReturnType<typeof useP2p.getState>) =>
    p.contacts.find(c => c.ik === p.rooms[room]?.peer)
  const counted = (initial = false) => {
    const p = initial ? useP2p.getInitialState() : useP2p.getState()
    const prefs = (initial ? store.getInitialState() : store.getState()).notifyPrefs
    const counts = p.rooms[room]
    return {
      pings: counts && badgeOf(prefs, scope) ? counts.pings : 0,
      unread: !!counts?.unread && !mutedOf(prefs, scope, account.time.now()),
    }
  }
  const at = (initial: boolean) =>
    built(
      () => {
        const p = initial ? useP2p.getInitialState() : useP2p.getState()
        const { unread, pings } = counted(initial)
        return [contact(p), unread, pings] as const
      },
      ([peer, unread, pings]): PlaceRowState => ({
        face: peer ? { kind: 'key', ik: peer.ik } : { kind: 'none' },
        label: { kind: 'name', of: p2pName(peer ? displayName(peer) : '', false) },
        where: 'P2P direct message',
        generic: unnamed('P2P direct message'),
        peer: false,
        unread,
        pings,
      })
    )
  const live: Live<PlaceRowState> = {
    get: at(false),
    initial: at(true),
    subscribe: changed => {
      const stops = [useP2p.subscribe(changed), store.subscribe(changed)]
      return () => stops.forEach(stop => stop())
    },
  }
  return {
    row: () => live,
    open: () => {
      const peer = contact(useP2p.getState())
      if (!peer) return
      p2p.openHome()
      void p2pDm.openDm(peer.ik)
    },
    read: () => {
      const { unread, pings } = counted()
      return unread || pings ? [room] : []
    },
    markRead: () => void p2pDm.markRead(room),
  }
}

// A place as a list of places shows it (the places visited, the places with something unread):
// who or what it is, what is unread there, opening it and marking it read.
export const placeRow = defineFeature<PlaceRow>('placeRow', {
  hostedServer,
  p2pRoom: peerRoom,
  hostedDm,
  p2pDm: peerDm,
})
