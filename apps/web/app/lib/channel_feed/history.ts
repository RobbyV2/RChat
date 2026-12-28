// Private channel history for the open feed. Keep the cursor and results with
// the caller. Reading a page neither opens a conversation nor marks it read.
import { apiBaseOf, ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { mutedOf } from '../notify'
import { mutedAuthors } from '../profile_posts/mutes'
import { Ended } from '../slices/ctx'
import type { Channel, Message } from '../types'
import { canReadChannels, eligibleChannel } from './sources'

export const MAX_CHANNELS = 12
const PAGE = 50
const CONCURRENCY = 3

export type Source = { server: string; channel: number }
export type Filter = 'all' | 'announcements' | 'mirrors' | 'messages'
export type Entry = { source: Source; message: Message; kind: Exclude<Filter, 'all'> }

type Page = { entries: Entry[]; before: number | null; unavailable: Source[] }

function muted(account: AccountSession, { server, channel }: Source) {
  return mutedOf(
    account.store.getState().notifyPrefs,
    { kind: 'channel', id: channel, server },
    account.time.now()
  )
}

const expired = (until: number | null, now: number) =>
  until != null && (!Number.isFinite(until) || until * 1000 <= now)

function hasAttachment(message: Message, now: number) {
  const media = message.media
  return !!media && !media.removed && !expired(media.expires_at, now)
}

function classify(
  account: AccountSession,
  channel: Channel,
  message: Message,
  filter: Filter
): Entry['kind'] | null {
  const now = account.time.now()
  if (
    !Number.isSafeInteger(message.id) ||
    message.id <= 0 ||
    message.channel_id !== channel.id ||
    message.dm_id !== null ||
    message.thread_root_id !== null ||
    (message.kind !== 'user' && message.kind !== 'poll') ||
    message.e2ee ||
    message.unreadable ||
    message.call ||
    message.pin_message_id != null ||
    message.follow?.p2p ||
    expired(message.expires_at, now) ||
    (!message.content.trim() &&
      !message.poll &&
      !hasAttachment(message, now) &&
      !message.rich_embeds?.length &&
      !message.webhook?.embeds?.length &&
      !message.components?.length)
  )
    return null

  const { blocked } = account.store.getState()
  const hidden = mutedAuthors(account).get()
  const excluded = (username: string) => blocked[username] === true || hidden.has(username)
  if (excluded(message.author.username)) return null
  for (const ref of [message.forward, message.reply_to?.forward]) {
    if (
      ref &&
      (ref.origin_dm ||
        ref.origin === 'Direct message' ||
        ref.origin_sensitive ||
        ref.p2p ||
        (ref.author && excluded(ref.author.username)))
    )
      return null
  }
  if (message.reply_to?.author && excluded(message.reply_to.author.username)) return null

  // A mirror is a published message. Keep its distinct source label even
  // when it appears under the broader announcements filter.
  const kind = message.follow
    ? 'mirrors'
    : channel.announcement || message.published_at != null
      ? 'announcements'
      : 'messages'
  return filter === 'all' || filter === kind || (filter === 'announcements' && kind === 'mirrors')
    ? kind
    : null
}

export function visibleEntry(
  account: AccountSession,
  source: Source,
  message: Message,
  kind: Filter
): boolean {
  const channel = eligibleChannel(account, source)
  return !!channel && !muted(account, source) && classify(account, channel, message, kind) !== null
}

export async function channelPage(
  account: AccountSession,
  sources: readonly Source[],
  kind: Filter,
  before: number | null,
  signal: AbortSignal
): Promise<Page> {
  if (before !== null && (!Number.isSafeInteger(before) || before <= 0))
    throw Error('Invalid channel feed cursor.')
  const selected: Source[] = []
  for (const { server, channel } of sources) {
    if (selected.some(s => s.server === server && s.channel === channel)) continue
    if (selected.length === MAX_CHANNELS) throw Error(`Choose up to ${MAX_CHANNELS} channels.`)
    selected.push({ server, channel })
  }
  const { me, token } = account.store.getState()
  const owner = me?.username
  const origin = account.conn.origin
  const base = apiBaseOf(account)
  const stop = AbortSignal.any([signal, account.lifetime.sessionMark()])
  function check() {
    stop.throwIfAborted()
    const state = account.store.getState()
    if (
      !canReadChannels(account) ||
      owner !== state.me?.username ||
      token !== state.token ||
      origin !== account.conn.origin ||
      base !== apiBaseOf(account)
    )
      throw new Ended('The active account changed.')
  }

  const pages = new Map<Source, Message[]>()
  let next = 0
  async function read() {
    while (next < selected.length) {
      check()
      const source = selected[next++]
      if (!eligibleChannel(account, source) || muted(account, source)) continue
      const messages = await sendTo(
        account,
        ask.call(ops.channel_messages, {
          path: { id: source.channel },
          query: { before, limit: PAGE },
          signal: stop,
        })
      ).catch(() => null)
      check()
      if (
        !messages ||
        messages.length > PAGE ||
        !eligibleChannel(account, source) ||
        muted(account, source)
      )
        continue
      // A cursor must strictly decrease, even on a faulty or repeated response.
      if (
        messages.some(
          m => !Number.isSafeInteger(m.id) || m.id <= 0 || (before !== null && m.id >= before)
        )
      )
        continue
      pages.set(source, messages)
    }
  }
  await Promise.all(Array.from({ length: Math.min(CONCURRENCY, selected.length) }, read))
  check()

  const unavailable: Source[] = []
  const matches = new Map<number, Entry>()
  let floor = 0
  for (const source of selected) {
    const channel = eligibleChannel(account, source)
    if (channel && muted(account, source)) continue
    const messages = pages.get(source)
    if (!channel || !messages) {
      unavailable.push(source)
      continue
    }
    // IDs increase across the instance. A full channel page might have older
    // rows just below its oldest ID. Only the range covered by every source
    // is safe to emit, even if one full page had no matches at all.
    if (messages.length === PAGE) floor = Math.max(floor, Math.min(...messages.map(m => m.id)))
    for (const row of messages) {
      const match = classify(account, channel, row, kind)
      if (!match || matches.has(row.id)) continue
      const message =
        row.media && !hasAttachment(row, account.time.now()) ? { ...row, media: null } : row
      matches.set(row.id, { source, message, kind: match })
    }
  }
  const ordered = [...matches.values()]
    .filter(entry => entry.message.id >= floor)
    .sort((a, b) => b.message.id - a.message.id)
  const entries = ordered.slice(0, PAGE)
  const cursor = ordered.length > PAGE ? entries[PAGE - 1].message.id : floor
  return { entries, before: cursor > 1 ? cursor : null, unavailable }
}
