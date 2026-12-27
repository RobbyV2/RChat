import type { ProfilePostNotice, ProfilePostNotices } from '../api/gen'
import { statusOf } from '../api_errors'
import { ask, ops, sendTo } from '../asks'
import type { FeedReader } from './readers'
import { available } from './timeline'

// A notice id is meaningful on only one site, for one session. Keep the
// binding with the page so even a delayed click cannot mark a different inbox.
export interface NoticePage {
  owner: string
  items: ProfilePostNotice[]
  next: number | null
}

const valid = (id: number | null): id is number => Number.isSafeInteger(id) && id !== null && id > 0

function visible(reader: FeedReader, item: ProfilePostNotice) {
  const actor = item.actor.username
  const me = reader.source.viewer
  if (!valid(item.id) || !reader.visible(actor) || (actor === me && item.kind !== 'poll_closed'))
    return false
  if (item.kind === 'follow') return item.post_id === null && item.post_author === null
  const author = item.kind === 'boost' || item.kind === 'favourite' ? me : actor
  return !!author && valid(item.post_id) && item.post_author === author && reader.visible(author)
}

export async function readNotices(
  reader: FeedReader,
  before: number | null,
  request: AbortSignal
): Promise<NoticePage | null> {
  if (!available(reader, 'alerts') || request.aborted || (before !== null && !valid(before)))
    return null
  const { account, source } = reader
  const signal = AbortSignal.any([request, account.lifetime.sessionMark()])
  let page: ProfilePostNotices
  try {
    page = await sendTo(
      account,
      ask.call(ops.profile_posts_notices, {
        query: { before, limit: 20, server: source.server },
        signal,
      })
    )
  } catch (error) {
    // A refresh refusal must remove even a previously successful page.
    const status = statusOf(error)
    if (signal.aborted || status === 401 || status === 403 || status === 404) return null
    throw error
  }
  if (signal.aborted || !available(reader, 'alerts')) return null
  const next = page.next_before
  return {
    owner: reader.key,
    items: page.notices.filter(
      item => visible(reader, item) && (before === null || item.id < before)
    ),
    next: valid(next) && (before === null || next < before) ? next : null,
  }
}

export async function markNoticesRead(reader: FeedReader, page: NoticePage, only?: number) {
  if (page.owner !== reader.key || !available(reader, 'alerts')) return []
  const ids = page.items
    .filter(item => !item.read && (only === undefined || only === item.id) && visible(reader, item))
    .map(item => item.id)
  if (!ids.length) return []
  const { account, source } = reader
  const signal = account.lifetime.sessionMark()
  await sendTo(
    account,
    ask.call(ops.profile_posts_notices_read, {
      body: { ids },
      query: { server: source.server },
      signal,
    })
  )
  return signal.aborted || !available(reader, 'alerts') ? [] : ids
}
