import { ops, type PlaceAddress, type PlaceLocation } from './api/gen'
import { operation, sendTo } from './asks'
import type { AccountSession } from './client/session'
import { LOOKUPS_MAX, NONE_TTL_MS } from './forward_locate'
import { placeLinkPath, type PlaceTarget } from './message_links'
import { time } from './platform/time'
import type { WsEvent } from './types'
import type { View } from './view'
import { channelTarget } from './viewing'

type Hosted = Exclude<PlaceTarget, { kind: 'peer' }>

const roomOf = (place: View) =>
  place.kind === 'dm'
    ? ({ kind: 'dm', dm_id: place.dmId } as const)
    : ({ kind: 'channel', server: place.server, channel_id: place.channelId } as const)

export function addressOf(place: Hosted, showSensitive: boolean): PlaceAddress {
  switch (place.kind) {
    case 'server':
      return place
    case 'channel':
    case 'dm':
      return roomOf(place)
    case 'thread':
      if (place.place.kind === 'dm')
        return { kind: 'dm_thread', dm_id: place.place.dmId, root: place.root }
      return {
        kind: 'thread',
        server: place.place.server,
        channel_id: place.place.channelId,
        root: place.root,
        show_sensitive: showSensitive,
      }
    case 'message':
      return {
        kind: 'message',
        place: roomOf(place.place),
        id: place.id,
        thread_root_id: place.thread,
        show_sensitive: showSensitive,
      }
  }
}

export function revealsPlace(owner: AccountSession, place: Hosted) {
  const room = place.kind === 'message' || place.kind === 'thread' ? place.place : null
  if (room?.kind !== 'channel') return false
  return revealsChannel(owner, room)
}

export function revealsChannel(owner: AccountSession, room: Extract<View, { kind: 'channel' }>) {
  const state = owner.store.getState()
  const target = channelTarget(
    state.me?.username ?? null,
    'instance',
    room.server,
    { id: room.channelId, sensitive: true },
    owner.conn
  )
  return !!owner.viewing.canView(target)
}

interface Entry {
  target: Hosted
  consent: boolean
  access: string
  value?: PlaceLocation | null
  until: number
}

// A mounted message reserves its destinations together. Other messages using those destinations
// share its pending request. A late response can only complete its original entry.
export class PlaceLookups {
  private entries = new Map<string, Entry>()
  private listeners = new Set<() => void>()
  private revision = 0
  private stopExpiry?: () => void
  version = () => this.revision
  subscribe = (fn: () => void) => {
    this.listeners.add(fn)
    this.stopExpiry ??= time().every(NONE_TTL_MS, () => {
      let expired = false
      for (const [key, entry] of this.entries) {
        if (entry.until > time().now()) continue
        this.entries.delete(key)
        expired = true
      }
      if (expired) this.changed()
    })
    return () => {
      this.listeners.delete(fn)
      if (!this.listeners.size) {
        this.stopExpiry?.()
        this.stopExpiry = undefined
      }
    }
  }
  private changed() {
    this.revision++
    for (const notify of this.listeners) notify()
  }
  get(key: string, consent: boolean, access: string) {
    const entry = this.entries.get(key)
    return entry?.consent === consent && entry.access === access && entry.until > time().now()
      ? entry.value
      : undefined
  }
  async load(
    places: readonly { target: Hosted; consent: boolean }[],
    access: string,
    request: (batch: PlaceAddress[]) => Promise<(PlaceLocation | null)[]>
  ) {
    const batch: Entry[] = []
    const now = time().now()
    for (const { target, consent } of places.slice(0, 10)) {
      const key = placeLinkPath(target)
      const old = this.entries.get(key)
      if (old && old.consent === consent && old.access === access && old.until > now) continue
      this.entries.delete(key)
      if (this.entries.size >= LOOKUPS_MAX) this.entries.delete(this.entries.keys().next().value!)
      const entry: Entry = { target, consent, access, until: Infinity }
      this.entries.set(key, entry)
      batch.push(entry)
    }
    if (!batch.length) return
    try {
      const found = await request(batch.map(e => addressOf(e.target, e.consent)))
      batch.forEach((entry, index) => {
        entry.value = found[index]
        if (!entry.value) entry.until = time().now() + NONE_TTL_MS
      })
    } catch {
      // A failed transport lookup has no access decision. Leave the pill neutral until a retry.
      for (const entry of batch) entry.until = time().now() + NONE_TTL_MS
    }
    this.changed()
  }
  forget(event: WsEvent) {
    const stale = (target: Hosted) => {
      const room = target.kind === 'thread' || target.kind === 'message' ? target.place : target
      const id =
        target.kind === 'thread' ? target.root : target.kind === 'message' ? target.id : null
      switch (event.type) {
        case 'message_updated':
          return id === (event.message?.id ?? event.id)
        case 'message_deleted':
          return id === event.id
        case 'messages_deleted':
          return id !== null && event.ids.includes(id)
        case 'server_updated':
          return room.kind !== 'dm' && room.server === event.server.name
        case 'server_deleted':
          return room.kind !== 'dm' && room.server === event.name
        case 'server_renamed':
          return (
            room.kind !== 'dm' &&
            (room.server === event.server.name || room.server === event.old_name)
          )
        case 'channel_deleted':
        case 'channel_renamed':
        case 'channel_updated':
        case 'member_joined':
        case 'member_left':
        case 'members_purged':
        case 'member_kicked':
        case 'server_banned':
        case 'member_roles_changed':
        case 'roles_changed':
        case 'role_updated':
        case 'admin_changed':
        case 'channel_perms_changed':
        case 'channels_perms_changed':
          return room.kind !== 'dm' && room.server === event.server
        default:
          return false
      }
    }
    let changed = false
    for (const [key, entry] of this.entries) {
      if (!stale(entry.target)) continue
      this.entries.delete(key)
      changed = true
    }
    if (changed) this.changed()
  }
}

const bySession = new WeakMap<object, PlaceLookups>()
export function placeLookups(owner: AccountSession) {
  const session = owner.lifetime.sessionMark()
  let cache = bySession.get(session)
  if (!cache) {
    cache = new PlaceLookups()
    bySession.set(session, cache)
  }
  return cache
}

export const forgetPlaceLocations = (owner: AccountSession, event: WsEvent) =>
  bySession.get(owner.lifetime.sessionMark())?.forget(event)

export const requestPlaces = (owner: AccountSession, body: PlaceAddress[]) =>
  sendTo(owner, operation(ops.place_locations, { body }))
