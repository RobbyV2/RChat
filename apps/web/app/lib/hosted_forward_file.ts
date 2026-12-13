import { ask, sendTo } from './asks'
import type { AccountSession } from './client/session'
import { canForward, type ForwardClip } from './forward'
import { limitsOf } from './instance_limits'
import { statusOf } from './api_errors'
import { SHARE_ROOM_TEXT } from './p2p/blobs'
import { ops } from './api/gen'

// Keep the exact located message and the account that was allowed to read it.
async function hostedForwardSource(
  account: AccountSession,
  clip: ForwardClip,
  current: () => boolean
) {
  const source = clip.source
  if (clip.p2p || !source || source.kind === 'p2p' || !current()) return null
  const place = await sendTo(
    account,
    ask.call(ops.message_lookup, { path: { id: clip.id }, query: { preview: false } })
  ).catch(() => null)
  if (
    !current() ||
    !place ||
    (source.kind === 'channel'
      ? place.channel_id !== source.id ||
        (source.server !== undefined && source.server !== place.server)
      : place.dm_id === null || source.identity !== undefined)
  )
    return null

  const page = { around: clip.id, limit: 1 }
  const rows =
    place.thread_root_id !== null
      ? ask.threadMessages(place.thread_root_id, page)
      : place.channel_id !== null
        ? ask.channelMessages(place.channel_id, page)
        : place.dm_id !== null
          ? ask.dmMessages(place.dm_id, page)
          : null
  if (!rows) return null
  const read = async () => {
    if (!current()) return null
    const items = await sendTo(account, rows).catch(() => [])
    const message = items.find(
      m =>
        m.id === clip.id &&
        m.channel_id === place.channel_id &&
        m.dm_id === place.dm_id &&
        m.thread_root_id === place.thread_root_id
    )
    return current() && message && canForward(message) && !message.unreadable ? message : null
  }
  return { place, read }
}

export async function hostedForwardPoll(
  account: AccountSession,
  clip: ForwardClip,
  current: () => boolean
) {
  const source = await hostedForwardSource(account, clip, current)
  return source ? ((await source.read())?.poll ?? null) : null
}

// Resolve the exact message with the sending account, even when the same file appears in
// several places. A pending clipboard entry never holds media addresses or credentials.
export async function hostedForwardFile(
  account: AccountSession,
  clip: ForwardClip,
  current: () => boolean,
  shareRoom: () => Promise<number | null>,
  signal?: AbortSignal
) {
  const source = clip.source
  if (clip.p2p || !source || source.kind === 'p2p' || !current()) return null
  const session = account.lifetime.sessionMark()
  const mark = signal ? AbortSignal.any([signal, session]) : session
  const here = () => current() && !mark.aborted && account.store.getState().settings.asset_uploads
  if (!here()) return null
  const resolved = await hostedForwardSource(account, clip, here)
  if (!resolved) return null
  const { place } = resolved
  const media = async () => {
    const message = await resolved.read()
    const file = message?.media
    return here() &&
      file?.kind === 'server' &&
      !file.removed &&
      (file.expires_at === null || file.expires_at * 1000 > account.time.now())
      ? file
      : null
  }
  const first = await media()
  if (!first) return null
  const space = await shareRoom()
  if (!here()) return null
  if (space !== null && (first.size ?? 0) > space) throw new Error(SHARE_ROOM_TEXT)
  const size = first.size ?? limitsOf(account.store.getState().instance).upload_bytes
  const bound = space === null ? size : Math.min(size, space)
  const bytes = await sendTo(
    account,
    ask.mediaBlob(first.id, place.server ?? undefined, mark, bound)
  ).catch(error => {
    if (statusOf(error) === 413)
      throw new Error(
        'This attachment exceeds the available copy size. Turn off Include attachments to forward the message.'
      )
    return null
  })
  if (!bytes || !here() || (first.size !== null && bytes.size !== first.size)) return null
  const file = new File([bytes], first.filename, { type: first.mime || bytes.type })
  return {
    file,
    spoiler: first.spoiler,
    alt: first.alt ?? undefined,
    // Hashing and making a preview can take time. Recheck the source before retaining and
    // sending a file, including a removal or a new spoiler flag while the bytes were read.
    available: async () => {
      const latest = await media().catch(() => null)
      return (
        !!latest &&
        latest.id === first.id &&
        latest.spoiler === first.spoiler &&
        latest.alt === first.alt &&
        latest.filename === first.filename
      )
    },
  }
}
