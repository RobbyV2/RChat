import type { StoreApi } from 'zustand'
import { isRecord } from '../../bytes'
import { time } from '../../platform/time'
import { replyPreference } from '../../reply_preference'
import { badgeView, type BadgeView } from '../badge'
import { b64u, randomBytes } from '../canonical'
import { isKeyId } from '../keys'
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
  request?: string
  // Older holders send snapshots and unnumbered patches only.
  rev?: number
  inbox?: true
  links?: true
  details?: true
  me: string
  full: boolean
  fields: Partial<Basics>
  rooms?: Delta<P2pState['rooms'][string]>
  servers?: Delta<ServerView>
  badge?: P2pState['badge']
  badges?: Delta<BadgeView>
}

// Keep a read-only view, without the member pages or management records.
const readerServer = (v: ServerView): ServerView => ({
  ...v,
  stages: undefined,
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
  const send = (st: P2pState, previous?: P2pState, request?: string) => {
    if (!st.countsLoaded || st.me !== me || st.reader) return
    if (!previous?.countsLoaded) previous = undefined
    const update: Update = {
      stream,
      ...(request ? { request } : {}),
      inbox: true,
      links: true,
      details: true,
      me,
      full: !previous,
      fields: Object.fromEntries(
        fields.filter(key => st[key] !== previous?.[key]).map(key => [key, st[key]])
      ),
      rooms: changes(st.rooms, previous?.rooms),
      servers: changes(st.servers, previous?.servers, readerServer),
      badges: changes(st.badges, previous?.badges, badgeView),
      ...(st.badge !== previous?.badge ? { badge: st.badge } : {}),
    }
    if (
      !update.full &&
      !update.rooms?.length &&
      !update.servers?.length &&
      !update.badges?.length &&
      !('badge' in update) &&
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
    request(id?: unknown) {
      if (id !== undefined && (typeof id !== 'string' || !/^[\w-]{16}$/.test(id))) return
      wanted = true
      send(store.getState(), undefined, id)
    },
    changed(ids: string[]) {
      if (!wanted) return
      try {
        for (let i = 0; i < ids.length; i += 128)
          channel.postMessage({ me, stream, changed: ids.slice(i, i + 128) })
      } catch {
        // Closing the channel must never block a local edit or redaction.
      }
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

function badgeRows(rows: unknown, full: boolean) {
  if (rows === undefined) return true
  return (
    Array.isArray(rows) &&
    rows.every(pair => {
      if (!Array.isArray(pair) || pair.length !== 2) return false
      const [ik, value] = pair
      if (typeof ik !== 'string' || !ik || Object.hasOwn(Object.prototype, ik)) return false
      if (value === null) return !full
      if (!isRecord(value) || value.ik !== ik) return false
      const { ok, todo } = value
      return (
        (ok === null ||
          (isRecord(ok) &&
            typeof ok.sub === 'string' &&
            Number.isSafeInteger(ok.checked) &&
            Number.isSafeInteger(ok.exp) &&
            !('token' in ok))) &&
        (todo === null ||
          (isRecord(todo) && Number.isSafeInteger(todo.tried) && !('token' in todo)))
      )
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
  if (raw.full && Object.hasOwn(raw, 'badge') !== (raw.badges !== undefined)) return false
  if ('badge' in raw && raw.badge !== null) {
    const b = raw.badge
    if (
      !isRecord(b) ||
      'token' in b ||
      typeof b.on !== 'boolean' ||
      typeof b.confirmed !== 'boolean' ||
      typeof b.ik !== 'string' ||
      typeof b.sub !== 'string' ||
      !Number.isSafeInteger(b.exp) ||
      !Number.isSafeInteger(b.at)
    )
      return false
  }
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
    badgeRows(raw.badges, raw.full) &&
    rowsOk(raw.rooms, raw.full, false) &&
    rowsOk(raw.servers, raw.full, true)
  )
}

// The channel is scoped to the locked database, including the local identity
// slot. Accept only the snapshot requested by this tab, never a buffered
// update for another reader. A suspended or older holder uses the local path.
export function readerSnapshot(channel: ChannelLike): Promise<Update | null> {
  const id = b64u(randomBytes(12))
  return new Promise(resolve => {
    const done = (view: Update | null) => {
      cancel()
      channel.onmessage = null
      resolve(view)
    }
    const cancel = time().after(200, () => done(null))
    channel.onmessage = ({ data }) => {
      const view = isRecord(data) && data.view
      if (
        isRecord(view) &&
        view.request === id &&
        view.full === true &&
        view.rev !== undefined &&
        view.badges !== undefined &&
        isKeyId(view.me) &&
        viewOf(view, view.me)
      )
        done(view)
    }
    try {
      channel.postMessage({ ask: 'snapshot', id })
    } catch {
      done(null)
    }
  })
}

// Incoming patches are scoped by identity and by the current holder. Copy
// named fields only, even if a newer release includes additional state.
export function readerViews(store: StoreApi<P2pState>, me: string, channel?: ChannelLike | null) {
  let stream: string | null = null
  let rev: number | undefined
  let inbox = false
  let links = false
  let details = false
  let badges = false
  let missing = 0
  const retired = new Set<string>()
  return {
    get live() {
      return stream !== null
    },
    get badges() {
      return badges
    },
    get inbox() {
      return inbox
    },
    get links() {
      return links
    },
    get details() {
      return details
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
      if (update.full) badges = update.badges !== undefined
      if (update.badges) patch.badges = merge(st.badges, update.badges, update.full)
      if ('badge' in update) patch.badge = update.badge
      stream = update.stream
      inbox = update.inbox === true
      links = update.links === true
      details = update.details === true
      rev = update.rev
      missing = 0
      store.setState(patch)
      return true
    },
  }
}
