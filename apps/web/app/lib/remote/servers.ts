import { policyOf } from '../policy'
import type { Message, RemoteMembership } from '../api/gen'
import { ask, asked, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { parseInviteAt, type RemoteInvite } from '../invite'
import { fromPages, type PagesSource } from '../load'
import { cell, type Cell } from '../place/live'
import {
  formatQualified,
  hostOf,
  isHomeHost,
  isHost,
  normalizeHost,
  parseQualified,
} from '../qualified'
import type { RChatState } from '../store_types'
import { rememberHead } from './unread'

export type Place = { host: string; server: string }
export type Join = Place & { credential: 'open' | 'code' | 'password'; value: string }
export type RemoteDialog = {
  kind: 'remote_servers'
  place?: Place
  // Invite secrets are short lived. Keep them out of serialized navigation state.
  invite?: () => Join
}

export const placeKey = ({ host, server }: Place) => JSON.stringify([host, server])
export const homeHost = (s: RChatState) => hostOf(s.instance?.public_url ?? '') ?? s.instanceHost
export const supportsRemote = (s: RChatState) =>
  !!s.me && !s.guest && !s.signedOut && !s.authExpired && s.settings.fed_servers_out !== undefined

export function joinDisabled(s: RChatState) {
  if (
    s.settings.fed === false ||
    (s.settings.fed_servers_out !== 'any' && s.settings.fed_servers_out !== 'listed')
  )
    return 'Servers on other instances are turned off for this site.'
  if (policyOf(s)?.values.join_remote_servers === false)
    return 'Servers on other instances are turned off for your account.'
  return null
}

// Keep explicit ports except HTTPS's default. Never treat a pasted URL as a bare host.
export function serverHost(raw: string) {
  if (!isHost(raw) || /:(?:0+)?$/.test(raw.trim())) return null
  const host = normalizeHost(raw).replace(/:443$/, '')
  const name = host.split(':')[0]
  if (name.startsWith('[') || name.length > 253 || /(?:^|\.)(?:\d+|0x[0-9a-f]*)$/.test(name))
    return null
  return host
}

export function inviteJoin(invite: RemoteInvite, home: string): Join | null {
  const host = hostOf(invite.origin)
  if (!host || !serverHost(host) || !invite.origin.startsWith('https://') || isHomeHost(host, home))
    return null
  return {
    host,
    server: invite.server,
    credential: invite.code ? 'code' : invite.password ? 'password' : 'open',
    value: invite.code ?? invite.password ?? '',
  }
}

export function pastedJoin(text: string, home: string): Join | null {
  const invite = parseInviteAt(text.trim(), 'https://' + home)
  return invite && inviteJoin(invite, home)
}

export function joinRequest(join: Join, home: string, signal: AbortSignal) {
  const host = serverHost(join.host)
  const name = join.server.trim().toLowerCase()
  if (!host || isHomeHost(host, home)) throw new Error('Enter the host of another instance.')
  if (!name || name === '.' || name === '..' || /[/\\\p{Cc}]/u.test(name))
    throw new Error('Enter the server name.')
  const value = join.value.trim()
  if (join.credential !== 'open' && !value) throw new Error('Enter the invite code or password.')
  const body =
    join.credential === 'code'
      ? { code: value }
      : join.credential === 'password'
        ? { password: value }
        : {}
  return asked(ask.call(ops.remote_join, { path: { host, name }, body, signal }), detail => {
    if (detail.name !== name) throw new Error('The instance answered for a different server.')
    return { host, server: detail.name }
  })
}

// Only pages of this session need refreshing after joining, leaving or reading.
const revisions = new WeakMap<AbortSignal, Cell<number>>()
export function membershipRevision(session: AbortSignal) {
  let revision = revisions.get(session)
  if (!revision) {
    revision = cell(0)
    revisions.set(session, revision)
  }
  return revision
}

export async function joinRemote(account: AccountSession, join: Join) {
  const state = account.store.getState()
  if (!supportsRemote(state)) throw new Error('Sign in to join a server on another instance.')
  const disabled = joinDisabled(state)
  if (disabled) throw new Error(disabled)
  const signal = account.lifetime.sessionMark()
  try {
    return await sendTo(account, joinRequest(join, homeHost(state) || account.conn.host, signal))
  } finally {
    if (!signal.aborted) membershipRevision(signal).set(n => n + 1)
  }
}

export async function leaveRemote(account: AccountSession, { host, server }: Place) {
  const signal = account.lifetime.sessionMark()
  await sendTo(account, ask.call(ops.remote_leave, { path: { host, name: server }, signal }))
  if (!signal.aborted) membershipRevision(signal).set(n => n + 1)
}

export const membershipPage = (cursor: string | null, signal: AbortSignal) =>
  ask.call(ops.remote_servers, { query: { cursor }, signal })

// The rail, directory and open chat must agree on the latest membership.
// Share the pager so a late response from one view cannot revive an older
// membership in another. Refresh all pages the reader already opened.
type MembershipPages = PagesSource<RemoteMembership> & { fresh(): boolean }
const lists = new WeakMap<AbortSignal, MembershipPages>()
export function membershipPages(account: AccountSession) {
  const session = account.lifetime.sessionMark()
  const existing = lists.get(session)
  if (existing) return existing
  let loaded = 0
  let fresh = false
  const source = fromPages<RemoteMembership>(
    account.time,
    async (cursor, cancel) => {
      const signal = AbortSignal.any([session, cancel])
      // The pager retains the old rows while replacing them, including on
      // failure. They can still be displayed, but cannot authorize a read.
      if (cursor === null) fresh = false
      const items: RemoteMembership[] = []
      let next = cursor
      let pages = 0
      do {
        signal.throwIfAborted()
        const page = await sendTo(account, membershipPage(next, signal))
        signal.throwIfAborted()
        items.push(...page.items)
        pages++
        next = page.next
      } while (cursor === null && next !== null && pages < loaded)
      loaded = cursor === null ? pages : loaded + 1
      if (cursor === null) fresh = true
      return { items, next }
    },
    placeKey,
    { showEmpty: false }
  )
  const stop = membershipRevision(session).subscribe(source.refresh)
  session.addEventListener('abort', stop, { once: true })
  const list = { ...source, fresh: () => fresh && !session.aborted }
  lists.set(session, list)
  return list
}

export function stateLine({ state, reason }: Pick<RemoteMembership, 'state' | 'reason'>) {
  if (reason === 'server_deleted') return 'This server was deleted.'
  if (reason === 'servers_out_off')
    return 'Servers on other instances are turned off for this site.'
  if (reason === 'account_not_allowed')
    return 'Servers on other instances are turned off for your account.'
  switch (state) {
    case 'active':
      return null
    case 'joining':
      return 'Joining…'
    case 'blocked_here':
      return 'This site does not connect to that instance.'
    case 'blocked_there':
      return 'That instance does not accept members from this site.'
    case 'halted':
    case 'unreachable':
      return 'That instance cannot be reached right now.'
    case 'banned':
      return 'You were banned from this server.'
    case 'removed':
      return 'You were removed from this server.'
    case 'refused':
      return 'Could not join. Check the invitation and try again.'
    default:
      return 'This server is unavailable.'
  }
}

// An unqualified user in a relayed reply belongs to the holder, never to our own instance.
export function remoteUsername(username: string, host: string) {
  const parsed = parseQualified(username)
  return formatQualified(parsed.name, parsed.host ?? host)
}

export function memberPage(place: Place, cursor: string | null, signal: AbortSignal) {
  const offset = Number(cursor)
  const limit = 50
  return asked(
    ask.call(ops.remote_members, {
      path: { host: place.host, name: place.server },
      query: { offset, limit },
      signal,
    }),
    items => ({ items, next: items.length === limit ? String(offset + limit) : null })
  )
}

function checkTimeline(host: string, channel: number, thread: number | null) {
  if (serverHost(host) !== host || !Number.isSafeInteger(channel) || channel < 1)
    throw new Error('Choose a channel on another instance.')
  if (thread !== null && (!Number.isSafeInteger(thread) || thread < 1))
    throw new Error('Choose a thread in this channel.')
}

export function messagePage(
  host: string,
  channel: number,
  thread: number | null,
  cursor: string | null,
  signal: AbortSignal,
  pinned = false
) {
  checkTimeline(host, channel, thread)
  const limit = 50
  const path = { host, id: thread ?? channel }
  const query = { limit, before: cursor ? Number(cursor) : undefined }
  const request = pinned
    ? ask.call(ops.remote_pins, { path: { host, id: channel }, signal })
    : thread === null
      ? ask.call(ops.remote_messages, { path, query, signal })
      : ask.call(ops.remote_thread, { path, query, signal })
  return asked(request, (items: Message[]) => {
    if (items.some(m => m.channel_id !== channel || m.dm_id !== null))
      throw new Error('The instance answered for a different channel.')
    if (items.some(m => m.thread_root_id !== thread))
      throw new Error('The instance answered for a different thread.')
    const ordered = pinned ? items : [...items].sort((a, b) => b.id - a.id)
    if (!pinned && cursor === null && ordered.length) {
      // Only the rendered copy is a read boundary. A cached response can
      // also supply the same message to pins, older history or another view.
      ordered[0] = { ...ordered[0] }
      rememberHead(host, channel, thread, signal, ordered[0])
    }
    return {
      items: ordered,
      next: !pinned && items.length === limit ? String(ordered[ordered.length - 1].id) : null,
    }
  })
}

// Activity can refer to a root far outside the latest page. Fetch that exact
// post through the channel's history gate before asking for its replies.
export function threadRoot(host: string, channel: number, root: number, signal: AbortSignal) {
  checkTimeline(host, channel, root)
  return asked(
    ask.call(ops.remote_messages, {
      path: { host, id: channel },
      query: { around: root, limit: 1 },
      signal,
    }),
    ([post]) => {
      if (
        !post ||
        post.id !== root ||
        post.channel_id !== channel ||
        post.dm_id !== null ||
        post.thread_root_id !== null
      )
        throw new Error('This thread is no longer available.')
      return post
    }
  )
}

export function sendMessage(
  host: string,
  channel: number,
  thread: number | null,
  content: string,
  signal: AbortSignal,
  mediaId?: string
) {
  checkTimeline(host, channel, thread)
  const path = { host, id: thread ?? channel }
  const body = mediaId ? { content, media_id: mediaId } : { content }
  return thread === null
    ? ask.call(ops.remote_send, { path, body, signal })
    : ask.call(ops.remote_reply, { path, body, signal })
}
