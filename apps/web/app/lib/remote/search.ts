import type { Message, SearchResult } from '../api/gen'
import { ask, asked, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { directoryEnabled, directoryHost } from '../fed/lookup'
import { inviteUrl, type RemoteInvite } from '../invite'
import type { Page } from '../load'
import { serverHost, type Place } from './servers'

function readablePost(message: Message) {
  return !message.unreadable && (message.kind === 'user' || message.kind === 'poll')
}

function inChannel(message: Message, channel: number) {
  return (
    message.channel_id === channel &&
    message.dm_id === null &&
    Number.isSafeInteger(message.id) &&
    message.id > 0 &&
    !message.e2ee &&
    !message.annotations?.length &&
    !message.annotations_more
  )
}

export function checkedMatches(
  place: Place,
  channel: number,
  page: Page<SearchResult>,
  cursor: string | null
) {
  if (
    page.items.length > 25 ||
    (page.next !== null && (!page.next || page.next === cursor)) ||
    page.items.some(({ server, message }) => {
      const root = message.thread_root_id
      return (
        server !== place.server ||
        !readablePost(message) ||
        !inChannel(message, channel) ||
        (root !== null && (!Number.isSafeInteger(root) || root < 1 || root >= message.id))
      )
    })
  )
    throw new Error('The instance returned an invalid page of channel matches.')
  return page
}

export function remoteSearchPage(
  place: Place,
  channel: number,
  text: string,
  cursor: string | null,
  signal: AbortSignal
) {
  if (serverHost(place.host) !== place.host || !Number.isSafeInteger(channel) || channel < 1)
    throw new Error('Choose a channel on another instance.')
  const q = text.trim()
  if (!q || q.includes('\0')) throw new Error('Enter text to search for.')
  return asked(
    ask.call(ops.remote_search, {
      path: { host: place.host, id: channel },
      query: { q, cursor },
      signal,
    }),
    page => checkedMatches(place, channel, page, cursor)
  )
}

// Search results carry no grants to fetch attachments or open a thread. Load
// an ordinary window around the post (or its root) first, on the same holder.
export function matchContext(
  account: AccountSession,
  { host, server }: Place,
  channel: number,
  hit: SearchResult,
  signal: AbortSignal
) {
  checkedMatches({ host, server }, channel, { items: [hit], next: null }, null)
  const session = account.lifetime.sessionMark()
  const current = AbortSignal.any([signal, session])
  const { id, thread_root_id: root } = hit.message
  const checkedWindow = (rows: Message[], wanted: number, thread: number | null) => {
    current.throwIfAborted()
    if (
      rows.some(m => !inChannel(m, channel) || m.thread_root_id !== thread) ||
      !rows.some(m => m.id === wanted && readablePost(m))
    )
      throw new Error('This message is no longer available in the channel.')
    return rows
  }
  return asked(
    ask.call(ops.remote_messages, {
      path: { host, id: channel },
      query: { around: root ?? id, limit: 7 },
      signal: current,
    }),
    async rows => {
      const messages = checkedWindow(rows, root ?? id, null)
      if (root === null) return { items: messages, next: null }
      const replies = await sendTo(
        account,
        ask.call(ops.remote_thread, {
          path: { host, id: root },
          query: { around: id, limit: 7 },
          signal: current,
        })
      )
      return {
        items: [...messages.filter(m => m.id === root), ...checkedWindow(replies, id, root)],
        next: null,
      }
    }
  )
}

// Directory requests use the home instance's public lookup service. They
// never carry a message query, a channel ID or the user's relay credentials.
export function publicServers(
  account: AccountSession,
  host: string,
  text: string,
  cursor: string | null,
  signal: AbortSignal
) {
  if (!directoryEnabled(account.store.getState()) || directoryHost(account, host) !== host)
    throw new Error('Public server search is unavailable here.')
  const q = text.trim()
  if ([...q].length > 100) throw new Error('Use at most 100 characters.')
  return asked(
    ask.call(ops.fed_directory, { path: { host }, query: { q, cursor }, signal }),
    page => ({
      items: page.servers.map(item => ({ ...item, invite: discoveryInvite(host, item.server) })),
      next: page.next,
    })
  )
}

export function discoveryInvite(host: string, server: string): RemoteInvite {
  if (
    serverHost(host) !== host ||
    !server ||
    server === '.' ||
    server === '..' ||
    /[/\\\p{Cc}]/u.test(server)
  )
    throw new Error('The instance returned an invalid server address.')
  const origin = 'https://' + host
  return { server, origin, password: null, url: inviteUrl(server, null, origin) }
}
