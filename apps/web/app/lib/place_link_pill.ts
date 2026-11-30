import type { LocatedServer, PlaceLocation } from './api/gen'
import { p2pNames, placeNames, type HeldOriginal, type PlaceNames } from './forward_pill'
import type { PlaceTarget } from './message_links'
import type { P2pState } from './p2p/app/store'
import { displayName } from './p2p/contacts'
import type { P2pPic } from './p2p/pictures'

export interface PlaceLabel {
  names?: PlaceNames
  dm?: string
  picture?: LocatedServer
  peerPicture?: P2pPic | null
  sensitive: boolean
  sent?: number
  thread?: string
}

export type PeerLink = Extract<PlaceTarget, { kind: 'peer' }>

export function hostedPlaceLabel(place: PlaceTarget, found: PlaceLocation): PlaceLabel {
  const { room, message } = found
  const time = message ? { sent: message.created_at } : {}
  const title =
    place.kind === 'thread' && message
      ? { thread: message.forwarded ? 'Forwarded message' : message.content || 'Thread' }
      : {}
  if (room.kind === 'dm') return { dm: room.username, sensitive: false, ...time, ...title }
  const server = room.server
  const channel = room.kind === 'channel' ? { id: room.channel_id, name: room.channel_name } : null
  return {
    names: placeNames(server.name, server.display_name, false, channel),
    picture: server,
    sensitive: room.kind === 'channel' && room.sensitive,
    ...time,
    ...title,
  }
}

type PeerState = Pick<P2pState, 'rooms' | 'servers' | 'contacts' | 'loading'>

// Every display name is read from this identity. An event's room and channel must match its URL
// before even the name of an otherwise readable room may show.
export function peerPlaceLabel(
  state: PeerState,
  place: PeerLink,
  held: HeldOriginal | null | undefined,
  revealThread = false
): PlaceLabel | null | undefined {
  const room = state.servers[place.room]
  if (state.loading || room?.awaitingAcl) return undefined
  const dm = state.rooms[place.room]
  if (!dm && room?.me !== 'join') return null
  if (dm && place.ch !== null) return null
  const ch = place.ch === null ? undefined : room?.channels.find(c => c.id === place.ch)
  if (place.ch !== null && !ch) return null
  if (place.event && held === undefined) return undefined
  if (place.event && (!held || held.room !== place.room || held.ch !== place.ch)) return null
  if (place.thread && held?.threadTitle === undefined) return null
  const heading = place.thread && revealThread ? { thread: held?.threadTitle || 'Thread' } : {}
  const time = held?.ts.length ? { sent: Math.floor(held.ts[0] / 1000) } : {}
  if (dm) {
    const contact = state.contacts.find(c => c.ik === dm.peer)
    return { dm: contact ? displayName(contact) : 'Contact', sensitive: false, ...time, ...heading }
  }
  const names = p2pNames(state.servers)({
    kind: 'room',
    room: place.room,
    ch: place.ch,
    ev: place.event ?? '',
  })
  return names
    ? { names, peerPicture: room.about.pic, sensitive: ch?.sensitive === true, ...time, ...heading }
    : null
}
