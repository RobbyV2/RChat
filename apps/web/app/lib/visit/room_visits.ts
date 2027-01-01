import { deadlineList } from '../deadline_list'
import { create } from 'zustand'
import type { RoomChannel, RoomMessage, RoomPage, RoomView, WsEvent } from '../api/gen'
import { ask, type Ask } from '../asks'
import { fromRequest, type LoadSource } from '../load'
import { hasBit } from '../perms'
import { time } from '../platform/time'
import { arr, int, obj, parseJson, str } from '../schema'
import { readLocal, writeLocal } from '../settings'
import { ChannelPermBit, type Message } from '../types'
import { parseAccountPath } from '../view'
import { channelTarget, type ViewPass, type ViewingTarget } from '../viewing'
import { ops } from '../api/gen'

// Published P2P servers read from outside: the ones this profile follows, the one that is open,
// and what the instance's bridge shows of them. A guest or an account that is no member reads
// them over the instance only and never gets a P2P identity for it.

export const ROOM_FOLLOWS_MAX = 20
const LIST_MAX = 400

export interface RoomFollow {
  id: string
  name: string
}

export interface RoomVisitState {
  follows: RoomFollow[]
  // The room that is open, the channel of it that shows, and the channel a link asked for that
  // waits for the room to load.
  open: { id: string; ch: string | null; want: string | null } | null
}

const FOLLOWS = obj({
  v: int({ min: 1, max: 1 }),
  rooms: arr(obj({ id: str({ min: 1, max: 128 }), name: str({ max: 200 }) }), { max: 100 }),
})

export const parseFollows = (raw: string | null): RoomFollow[] => {
  if (!raw) return []
  const read = parseJson(raw, FOLLOWS)
  if (!read.ok) return []
  const seen = new Set<string>()
  return read.value.rooms.filter(r => !seen.has(r.id) && seen.add(r.id)).slice(0, ROOM_FOLLOWS_MAX)
}

export const followsText = (rooms: RoomFollow[]) => JSON.stringify({ v: 1, rooms })

export const pageKey = (id: string, ch: string) => `${id}/${ch}`

export const roomPath = (id: string, ch: string | null = null) =>
  `/room/${encodeURIComponent(id)}/${ch === null ? '' : `${encodeURIComponent(ch)}/`}`

// The publication and channel a path of this site names, or null for any other path.
export const parseRoomPath = (href: string): { id: string; ch: string | null } | null => {
  const route = parseAccountPath(href)
  const found = route?.path.split(/[?#]/, 1)[0].match(/^\/room\/([^/]+)(?:\/([^/]+))?\/?$/)
  if (!found) return null
  try {
    const id = decodeURIComponent(found[1])
    const ch = found[2] === undefined ? null : decodeURIComponent(found[2])
    return id.length <= 128 && (ch === null || ch.length <= 128) ? { id, ch } : null
  } catch {
    return null
  }
}

// Match only a linked message in this exact visitor-facing publication.
export function roomMessageLink(publication: string, path: string, hash: string) {
  const room = parseRoomPath(path)
  if (!room?.ch || room.id !== publication || !hash.startsWith('#message-')) return null
  try {
    const id = decodeURIComponent(hash.slice('#message-'.length))
    return id && id.length <= 128 && !/\p{Cc}/u.test(id) ? { channel: room.ch, id } : null
  } catch {
    return null
  }
}

// Preserve the feed link only if the visited publication actually admitted
// the requested channel. A denied or stale target must not select a message
// in a fallback channel.
export function roomMessageFragment(
  href: string,
  requested: string | null,
  opened: { id: string; ch: string | null }
) {
  if (!requested || requested !== opened.ch) return ''
  const at = href.indexOf('#')
  if (at < 0) return ''
  const hash = href.slice(at)
  const linked = roomMessageLink(opened.id, href.slice(0, at), hash)
  return linked?.channel === opened.ch ? hash : ''
}

export const readsHistory = (c: Pick<RoomChannel, 'my_perms'>) =>
  hasBit(c.my_perms, ChannelPermBit.ReadHistory)

// Whether the viewer, a guest, may send text in the channel.
export const sendsHere = (c: Pick<RoomChannel, 'my_perms'>) =>
  hasBit(c.my_perms, ChannelPermBit.SendMessages)

// Whether the viewer, a guest, may join the voice channel.
export const joinsVoice = (c: Pick<RoomChannel, 'kind' | 'my_perms'>) =>
  c.kind === 'voice' && hasBit(c.my_perms, ChannelPermBit.Connect)

// A message that arrived, in its place: a message already listed takes the new copy.
export const withArrival = (list: RoomMessage[], m: RoomMessage): RoomMessage[] => {
  const at = list.findIndex(x => x.id === m.id)
  const next = at < 0 ? [...list, m] : list.map(x => (x.id === m.id ? m : x))
  return next.length > LIST_MAX ? next.slice(next.length - LIST_MAX) : next
}

// Earlier messages put before the ones listed, without the ones listed twice.
export const withOlder = (list: RoomMessage[], older: RoomMessage[]): RoomMessage[] => {
  const have = new Set(list.map(m => m.id))
  return [...older.filter(m => !have.has(m.id)), ...list]
}

// A visitor's message as the shared message text reads one: plain text by its author's name in
// the P2P server, without files or previews (nothing of it is fetched from outside).
export const asVisitMessage = (m: RoomMessage, num: number): Message => ({
  id: num,
  expires_at: m.expires_at ?? null,
  channel_id: null,
  dm_id: null,
  thread_root_id: null,
  author: {
    username: m.author.id,
    display_name: m.author.name,
    avatar_kind: 'identicon',
    avatar_color: null,
    avatar_image: null,
  },
  content: m.content,
  created_at: m.created_at,
  reply_count: 0,
  media: null,
  embeds: [],
  embeds_hidden: true,
  no_previews: true,
  rich_embeds: [],
  kind: 'user',
  call: null,
  reactions: [],
  reply_to: null,
  edited_at: m.edited_at ?? null,
  forward: null,
  pinned_at: null,
  pin_message_id: null,
  poll: null,
  webhook: m.author.hook ? { id: 0 } : null,
})

export interface RoomVisitDeps {
  send: <T>(request: Ask<T>) => Promise<T>
  follow: (publications: string[]) => void
  // Where the follows are kept for this profile; null keeps nothing.
  storageKey: () => string | null
  viewing: {
    canView: (t: ViewingTarget) => ViewPass | null
    requestViewing: (t: ViewingTarget) => Promise<ViewPass | null>
  }
  target: (id: string, c: RoomChannel) => ViewingTarget
  // Posts a guest's text in a channel.
  post: (id: string, ch: string, content: string) => Promise<RoomMessage>
}

type RoomEvent = Extract<WsEvent, { type: 'room_content' | 'room_updated' }>

export function createRoomVisits(deps: RoomVisitDeps) {
  const useRooms = create<RoomVisitState>(() => ({ follows: [], open: null }))
  const get = useRooms.getState
  const set = useRooms.setState
  const rooms = new Map<string, LoadSource<RoomView>>()
  const pages = new Map<string, LoadSource<RoomPage>>()
  const timers = new Map<string, ReturnType<typeof deadlineList>>()
  const forget = (key: string) => {
    timers.get(key)?.clear()
    timers.delete(key)
    pages.delete(key)
  }
  const live = (key: string, page: RoomPage): RoomPage => {
    const timer = timers.get(key)
    return timer ? { ...page, messages: timer.live(page.messages) } : { ...page, messages: [] }
  }
  const arrived = (key: string, m: RoomMessage) =>
    pages.get(key)?.change(page => live(key, { ...page, messages: withArrival(page.messages, m) }))

  const persist = (follows: RoomFollow[]) => {
    const key = deps.storageKey()
    if (key) writeLocal(key, follows.length ? followsText(follows) : null)
    set({ follows })
    deps.follow(follows.map(f => f.id))
  }

  const api = {
    useRooms,

    // Reads what this profile follows from its storage and follows it on the connection.
    restore() {
      const key = deps.storageKey()
      const follows = parseFollows(key ? readLocal(key) : null)
      rooms.clear()
      for (const key of pages.keys()) forget(key)
      set({ follows, open: null })
      deps.follow(follows.map(f => f.id))
    },

    // What the instance shows of the published room `id`.
    room(id: string): LoadSource<RoomView> {
      let source = rooms.get(id)
      if (!source)
        rooms.set(
          id,
          (source = fromRequest(time(), () =>
            deps.send(ask.call(ops.room_view, { path: { publication: id } }))
          ))
        )
      return source
    },

    // The newest messages of a channel the viewer agreed to look at.
    page(_pass: ViewPass, id: string, ch: string): LoadSource<RoomPage> {
      const key = pageKey(id, ch)
      let source = pages.get(key)
      if (!source) {
        const timer = deadlineList(time(), () =>
          pages.get(key)?.change(page => live(key, page), 'keep-refresh')
        )
        timers.set(key, timer)
        source = fromRequest(time(), async () => {
          const page = await deps.send(
            ask.call(ops.room_messages, {
              path: { publication: id, channel: ch },
              query: { before: null },
            })
          )
          if (timers.get(key) !== timer) return { ...page, messages: [] }
          return live(key, page)
        })
        pages.set(key, source)
      }
      return source
    },

    // The pass to look at a channel, when the viewer already agreed or it is not marked.
    pass(id: string, c: RoomChannel): ViewPass | null {
      return deps.viewing.canView(deps.target(id, c))
    },

    // Opens the published room `id`; `ch` is the channel to show once the room has loaded.
    visit(id: string, ch: string | null = null) {
      set({ open: { id, ch: null, want: ch } })
    },

    // The room loaded: it is followed from now on, under the name it has.
    seen(view: RoomView) {
      const follows = get().follows
      const mine = follows.find(f => f.id === view.id)
      if (mine?.name === view.name) return
      persist(
        mine
          ? follows.map(f => (f.id === view.id ? { id: view.id, name: view.name } : f))
          : [{ id: view.id, name: view.name }, ...follows].slice(0, ROOM_FOLLOWS_MAX)
      )
    },

    // Shows `channel` of the open room, after the viewer agreed to see it when it is marked;
    // null shows the list of channels.
    async pick(channel: RoomChannel | null) {
      const open = get().open
      if (!open) return
      if (channel === null) return set({ open: { id: open.id, ch: null, want: null } })
      const target = deps.target(open.id, channel)
      const pass = deps.viewing.canView(target) ?? (await deps.viewing.requestViewing(target))
      if (get().open?.id !== open.id) return
      set({ open: { id: open.id, ch: pass ? channel.id : null, want: null } })
    },

    leave() {
      if (get().open) set({ open: null })
    },

    unfollow(id: string) {
      persist(get().follows.filter(f => f.id !== id))
      rooms.delete(id)
      for (const key of [...pages.keys()]) if (key.startsWith(`${id}/`)) forget(key)
      if (get().open?.id === id) set({ open: null })
    },

    // Puts the page of earlier messages before the ones a channel shows.
    async older(id: string, ch: string, before: string) {
      const source = pages.get(pageKey(id, ch))
      if (!source) return
      const got = await deps.send(
        ask.call(ops.room_messages, { path: { publication: id, channel: ch }, query: { before } })
      )
      source.change(page =>
        live(pageKey(id, ch), {
          messages: withOlder(page.messages, got.messages),
          next: got.next ?? null,
        })
      )
    },

    // Sends a guest's text in a channel; the message shows once the bridge posted it.
    async post(id: string, ch: string, content: string) {
      const m = await deps.post(id, ch, content)
      arrived(pageKey(id, ch), m)
      return m
    },

    // Everything loaded is read again (the connection came back).
    refresh() {
      for (const source of rooms.values()) source.refresh()
      for (const source of pages.values()) source.refresh()
    },

    // Reads a room again after it changed. One that is no longer readable keeps nothing on
    // screen: its pages go, and the room shows only why it did not load.
    async reread(id: string) {
      const room = rooms.get(id)
      if (!room) return
      try {
        const view = await deps.send(ask.call(ops.room_view, { path: { publication: id } }))
        room.change(() => view)
        for (const [key, source] of pages) if (key.startsWith(`${id}/`)) source.refresh()
      } catch {
        for (const key of [...pages.keys()]) if (key.startsWith(`${id}/`)) forget(key)
        const open = get().open
        if (open?.id === id) set({ open: { id, ch: null, want: null } })
        room.retry()
      }
    },

    heard(ev: RoomEvent) {
      const id = ev.publication
      if (ev.type === 'room_updated') return void api.reread(id)
      const key = pageKey(id, ev.channel)
      if (ev.message) arrived(key, ev.message)
      else pages.get(key)?.refresh()
    },
  }
  return api
}

export type RoomVisits = ReturnType<typeof createRoomVisits>

export const roomTarget = (
  account: string | null,
  id: string,
  c: RoomChannel,
  connection: Parameters<typeof channelTarget>[4]
) =>
  channelTarget(
    account,
    'p2p',
    `room:${id}`,
    { id: c.id, name: c.name, sensitive: c.sensitive },
    connection
  )
