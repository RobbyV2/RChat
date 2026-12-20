import type { StoreApi } from 'zustand'
import { isRecord } from '../../bytes'
import { replyPreference } from '../../reply_preference'
import { b64u, randomBytes } from '../canonical'
import type { ChannelLike } from '../leader'
import type { ServerView } from '../server/types'
import type { P2pState } from './store'

// Only the public-facing fields of this identity travel to a reader. All
// navigation, drafts, keys, call handles and authority stay local to the tab.
const fields = ['name', 'pic', 'replyPreference', 'contacts', 'quantum', 'presence'] as const
type Basics = Pick<P2pState, (typeof fields)[number]>
type Delta<T> = [string, T | null][]
interface Update {
  stream: string
  // Older holders send snapshots and unnumbered patches only.
  rev?: number
  me: string
  full: boolean
  fields: Partial<Basics>
  rooms?: Delta<P2pState['rooms'][string]>
  servers?: Delta<ServerView>
}

// Keep a read-only view, without the member pages or management records.
const readerServer = (v: ServerView): ServerView => ({
  ...v,
  hooksManaged: false,
  owner: null,
  owners: [],
  perms: 0,
  rank: [-Infinity, ''],
  changeProfile: false,
  everyone: 0,
  members: [],
  waitingCount: undefined,
  mods: [],
  reached: [],
  reapply: [],
  carry: null,
  migrateDiff: null,
})

function changes<T>(next: Record<string, T>, previous?: Record<string, T>, project?: (v: T) => T) {
  if (next === previous) return
  const rows: Delta<T> = []
  for (const [id, value] of Object.entries(next))
    if (value !== previous?.[id]) rows.push([id, project ? project(value) : value])
  if (previous)
    for (const id of Object.keys(previous)) if (!Object.hasOwn(next, id)) rows.push([id, null])
  return rows
}

// Use the existing per-identity channel. Do no per-update work until a reader
// asks. The next holder of the lock has its own stream and begins with a full view.
export function publishViews(store: StoreApi<P2pState>, channel: ChannelLike, me: string) {
  const stream = b64u(randomBytes(12))
  let wanted = false
  let rev = 0
  const send = (st: P2pState, previous?: P2pState) => {
    if (!st.countsLoaded || st.me !== me || st.reader) return
    if (!previous?.countsLoaded) previous = undefined
    const update: Update = {
      stream,
      me,
      full: !previous,
      fields: Object.fromEntries(
        fields.filter(key => st[key] !== previous?.[key]).map(key => [key, st[key]])
      ),
      rooms: changes(st.rooms, previous?.rooms),
      servers: changes(st.servers, previous?.servers, readerServer),
    }
    if (
      !update.full &&
      !update.rooms?.length &&
      !update.servers?.length &&
      !Object.keys(update.fields).length
    )
      return
    try {
      update.rev = ++rev
      channel.postMessage({ view: update })
    } catch {
      // A tab closing or unable to clone a view cannot interrupt the node's own updates.
    }
  }
  const stop = store.subscribe((st, previous) => {
    if (wanted) send(st, previous)
  })
  // A tab already following a previous holder asks the new one again.
  channel.postMessage({ viewsAvailable: me })
  return {
    stream,
    request() {
      wanted = true
      send(store.getState())
    },
    stop,
  }
}

function merge<T>(current: Record<string, T>, rows: Delta<T>, full: boolean) {
  const result: Record<string, T> = full ? {} : { ...current }
  for (const [key, value] of rows) {
    if (key === '__proto__') continue
    if (value === null) delete result[key]
    else result[key] = value
  }
  return result
}

// Treat mismatched editions of the local channel as unavailable. The records
// inside each row are the same render data the holder itself uses.
function rowsOk(rows: unknown, full: boolean, server: boolean) {
  if (rows === undefined) return !full
  return (
    Array.isArray(rows) &&
    rows.every(row => {
      if (!Array.isArray(row) || row.length !== 2) return false
      const [key, value] = row
      if (typeof key !== 'string' || !key || Object.hasOwn(Object.prototype, key)) return false
      if (value === null) return !full
      if (!isRecord(value) || value.id !== key || !Number.isSafeInteger(value.seq)) return false
      return server
        ? typeof value.name === 'string' &&
            Array.isArray(value.channels) &&
            Array.isArray(value.members) &&
            isRecord(value.chans)
        : typeof value.peer === 'string' &&
            (value.readSeq === undefined || Number.isSafeInteger(value.readSeq)) &&
            typeof value.unread === 'number' &&
            typeof value.pings === 'number'
    })
  )
}

function viewOf(raw: unknown, me: string): raw is Update {
  if (
    !isRecord(raw) ||
    raw.me !== me ||
    typeof raw.stream !== 'string' ||
    !raw.stream ||
    (raw.rev !== undefined &&
      (typeof raw.rev !== 'number' || !Number.isSafeInteger(raw.rev) || raw.rev < 1)) ||
    !isRecord(raw.fields) ||
    typeof raw.full !== 'boolean'
  )
    return false
  const f = raw.fields
  return (
    (!raw.full || fields.every(key => Object.hasOwn(f, key))) &&
    (!('name' in f) || typeof f.name === 'string') &&
    (!('contacts' in f) ||
      (Array.isArray(f.contacts) &&
        f.contacts.every(
          c => isRecord(c) && typeof c.ik === 'string' && typeof c.name === 'string'
        ))) &&
    (!('pic' in f) ||
      f.pic === null ||
      (isRecord(f.pic) && isRecord(f.pic.s) && isRecord(f.pic.l))) &&
    (!('replyPreference' in f) || replyPreference(f.replyPreference) === f.replyPreference) &&
    (!('presence' in f) || isRecord(f.presence)) &&
    (!('quantum' in f) || isRecord(f.quantum)) &&
    rowsOk(raw.rooms, raw.full, false) &&
    rowsOk(raw.servers, raw.full, true)
  )
}

// Incoming patches are scoped by identity and by the current holder. Copy
// named fields only, even if a newer release includes additional state.
export function readerViews(store: StoreApi<P2pState>, me: string, channel?: ChannelLike | null) {
  let stream: string | null = null
  let rev: number | undefined
  let missing = 0
  const retired = new Set<string>()
  return {
    get live() {
      return stream !== null
    },
    get pageStream() {
      return rev === undefined ? null : stream
    },
    receive(update: unknown) {
      if (!viewOf(update, me) || retired.has(update.stream)) return false
      if (stream === update.stream && rev !== undefined) {
        if (update.rev === undefined || update.rev <= rev) return false
        // Once a gap is known, wait for a fresh snapshot. A delayed partial
        // update must never replace a newer room or reopen a removed one.
        if (update.full && update.rev < missing) return false
        if (!update.full && (missing || update.rev !== rev + 1)) {
          if (update.rev > missing) {
            missing = update.rev
            channel?.postMessage({ ask: 'view', me })
          }
          return false
        }
      } else if (!update.full && (stream !== update.stream || update.rev !== undefined)) {
        channel?.postMessage({ ask: 'view', me })
        return false
      }
      if (stream && stream !== update.stream) retired.add(stream)
      const st = store.getState()
      const patch: Partial<P2pState> = Object.fromEntries(
        fields.filter(k => Object.hasOwn(update.fields, k)).map(k => [k, update.fields[k]])
      )
      if (update.rooms) patch.rooms = merge(st.rooms, update.rooms, update.full)
      if (update.servers) patch.servers = merge(st.servers, update.servers, update.full)
      stream = update.stream
      rev = update.rev
      missing = 0
      store.setState(patch)
      return true
    },
  }
}
