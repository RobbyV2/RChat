import type { RChatState } from './store_types'
import type { Api } from './api'
import { apiOriginOf, operation, sendTo } from './asks'
import { ops } from './api/gen'
import { device } from './platform'
import { type SiteSettings, type Message } from './types'
import { guestCanPost } from './visitors'
import { refusalOf, statusOf } from './api_errors'

const sessions = new Map<string, string>()

const acquiring = new Map<string, Promise<unknown>>()

type GuestSwitches = Pick<
  SiteSettings,
  'guests_enabled' | 'guest_chat_enabled' | 'guest_voice_enabled'
>

// What the guest home promises, from the site's guest switches.
export function guestHomeLine(s: GuestSwitches) {
  const chat = s.guests_enabled && s.guest_chat_enabled === true
  const voice = s.guests_enabled && s.guest_voice_enabled === true
  const can =
    chat && voice
      ? 'send messages or join voice in servers that allow it.'
      : chat
        ? 'send messages in servers that allow it.'
        : voice
          ? 'read servers and join voice in servers that allow it.'
          : 'read servers but not post.'
  return "You're browsing as a guest. You can " + can
}

// What an account adds for a guest.
export const accountBenefits = (s: GuestSwitches) =>
  (s.guests_enabled && s.guest_chat_enabled === true ? 'send direct messages' : 'send messages') +
  ', add friends and get notified when someone mentions you.'

export function guestPostingStatus(s: RChatState, server: string | null, channel: number | null) {
  if (
    !s.guest ||
    server === null ||
    channel === null ||
    !guestCanPost(s.settings, s.servers[server], channel)
  )
    return 'off'
  return s.guestPosting[channel] ?? 'checking'
}

// What a guest posts through: an account's session, or a frame's connection.
type Posting = { api: Api }

const sessionKey = (client: Posting, server: string, widget?: string) =>
  widget
    ? widget + ':guest_session:' + server
    : 'rchat_guest_session:' + apiOriginOf(client) + ':' + server

// A guest's session in a P2P server published on the instance, by the publication's id.
const roomKey = (client: Posting, publication: string) =>
  'rchat_guest_session:' + apiOriginOf(client) + ':room:' + publication

const presented = (key: string): Record<string, string> => {
  const secret = sessions.get(key) ?? device().read(key)
  return secret ? { 'X-Guest-Session': secret } : {}
}

export function guestSessionHeaders(
  client: Posting,
  server: string,
  widget?: string
): Record<string, string> {
  return presented(sessionKey(client, server, widget))
}

// Until when this guest may not post in `channel` (null: they may now).
export const guestPostingUntil = (session: Posting, server: string, channel: number) =>
  sendTo(
    session,
    operation(ops.guest_chat_status, {
      path: { id: channel },
      headers: guestSessionHeaders(session, server),
    })
  )

// Until when this guest may not post in a channel of a published P2P server (null: they may
// now).
export const roomGuestUntil = (session: Posting, publication: string, channel: string) =>
  sendTo(
    session,
    operation(ops.room_guest_status, {
      path: { publication, channel },
      headers: presented(roomKey(session, publication)),
    })
  )

// Where a guest posts: a channel, or the channel of a widget.
export type GuestTarget = { channel: number } | { widget: string }

// Sends under the guest session kept at `key`. Only the first send acquires an identity. Once
// acquired, channels and threads can post concurrently. A failed acquisition leaves the next
// caller free to make its own attempt.
async function asGuest<T>(
  key: string,
  post: (secret: string | null) => Promise<{ session: string | null; out: T }>
): Promise<T> {
  const current = () => sessions.get(key) ?? device().read(key)
  const send = async (secret?: string | null) => {
    const result = await post(secret ?? null)
    if (result.session !== null) {
      sessions.set(key, result.session)
      device().write(key, result.session)
    }
    return result.out
  }
  const acquire = async (expired?: string): Promise<T> => {
    const pending = acquiring.get(key)
    if (pending) {
      await pending.catch(() => {})
      const secret = current()
      return secret && secret !== expired ? send(secret) : acquire(expired)
    }
    const first = () => {
      const stored = device().read(key)
      const secret = stored && stored !== expired ? stored : current()
      return send(secret === expired ? undefined : secret)
    }
    // Web Locks also coordinate the first send between same-origin tabs sharing storage.
    let entered = false
    const locked = async () => {
      try {
        if (typeof navigator !== 'undefined' && navigator.locks)
          return await navigator.locks.request(key, () => {
            entered = true
            return first()
          })
      } catch (e) {
        if (entered || !(e instanceof DOMException) || e.name !== 'SecurityError') throw e
      }
      return first()
    }
    const work = locked().finally(() => acquiring.delete(key))
    acquiring.set(key, work)
    return work
  }
  const session = current()
  if (!session) return acquire()
  try {
    return await send(session)
  } catch (e) {
    if (statusOf(e) === 401 && refusalOf(e).message === 'Guest session expired')
      return acquire(session)
    throw e
  }
}

const withSecret = (headers: Record<string, string>, secret: string | null) =>
  secret ? { ...headers, 'X-Guest-Session': secret } : headers

export function postGuest(
  client: Posting,
  server: string,
  to: GuestTarget,
  body: { content: string; reply_to?: number; thread_root_id?: number },
  headers: Record<string, string> = {},
  widget?: string
): Promise<Message | null> {
  return asGuest(sessionKey(client, server, widget), async secret => {
    const sent = withSecret(headers, secret)
    if ('channel' in to) {
      const { message, session } = await sendTo(
        client,
        operation(ops.guest_chat_post, { path: { id: to.channel }, body, headers: sent })
      )
      return { session, out: message }
    }
    const { message, session } = await sendTo(
      client,
      operation(ops.widget_post, { path: { id: to.widget }, body, headers: sent })
    )
    return { session, out: message ?? null }
  })
}

// A guest's text in a channel of a published P2P server.
export function postRoomGuest(
  client: Posting,
  publication: string,
  channel: string,
  body: { content: string; reply_to?: string }
) {
  return asGuest(roomKey(client, publication), async secret => {
    const { message, session } = await sendTo(
      client,
      operation(ops.room_guest_post, {
        path: { publication, channel },
        body,
        headers: withSecret({}, secret),
      })
    )
    return { session, out: message }
  })
}
