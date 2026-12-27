import type { Message, RemoteMembership } from '../api/gen'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { labelList, labelWith, type Label } from '../names'
import { isHost, normalizeHost } from '../qualified'

type Totals = { unread?: number | null; mentions?: number | null }
type Activity = Totals & { head: number; read: number }
type ThreadSummary = Activity & { root: number }
export type ChannelSummary = Activity & { channel: number; threads?: ThreadSummary[] | null }
export type CountedPlace = {
  host: string
  server: string
  state?: string
  channels?: ChannelSummary[] | null
} & Totals
export type CountedMembership = RemoteMembership & CountedPlace

const count = (value?: number | null) =>
  value && Number.isSafeInteger(value) && value > 0 ? value : 0
export function counts(item?: Totals & { state?: string }) {
  const active = item?.state === undefined || item.state === 'active'
  return { unread: active ? count(item?.unread) : 0, mentions: active ? count(item?.mentions) : 0 }
}

export function countLabel(item?: Totals & { state?: string }): Label {
  const { unread, mentions } = counts(item)
  const labels: Label[] = []
  if (unread) labels.push(labelWith`${unread} unread`)
  if (mentions) labels.push(mentions === 1 ? labelWith`1 mention` : labelWith`${mentions} mentions`)
  return labelList(labels, ' · ')
}

export function channelsOf(place: CountedPlace) {
  return new Map(
    place.state === 'active' ? place.channels?.map(row => [row.channel, row] as const) : []
  )
}

// Channel totals already include replies. The read positions are independent.
export function unreadThreads(channel?: ChannelSummary) {
  return channel?.threads?.filter(t => count(t.root) && countLabel(t)) ?? []
}

// An optimistic send, a pin or an older page can be rendered in the very same
// list. A refresh cancels the old page even while its rows remain on screen.
const latest = new WeakMap<Message, { host: string; signal: AbortSignal }>()
export function rememberHead(
  host: string,
  channel: number,
  thread: number | null,
  signal: AbortSignal,
  first?: Message
) {
  if (
    first &&
    count(first.id) &&
    first.channel_id === channel &&
    first.dm_id === null &&
    first.thread_root_id === thread &&
    !signal.aborted
  )
    latest.set(first, { host, signal })
}

export function historyHead(
  host: string,
  channel: number,
  first?: Message,
  thread: number | null = null
) {
  if (!first || first.channel_id !== channel || first.thread_root_id !== thread) return null
  const page = latest.get(first)
  return page?.host === host && !page.signal.aborted ? first.id : null
}

export async function markRemoteRead(
  account: AccountSession,
  host: string,
  channel: number,
  through: number,
  visible: () => boolean,
  thread: number | null = null,
  cancelled?: AbortSignal
) {
  const session = account.lifetime.sessionMark()
  const signal = cancelled ? AbortSignal.any([session, cancelled]) : session
  if (
    signal.aborted ||
    account.mode !== 'shown' ||
    !isHost(host) ||
    host !== normalizeHost(host) ||
    !count(channel) ||
    !count(through) ||
    (thread !== null && (!count(thread) || thread >= through)) ||
    !visible()
  )
    return false
  const body = thread === null ? { through } : { through, thread }
  const answer = await sendTo(
    account,
    ask.call(ops.remote_read, { path: { host, id: channel }, body, signal })
  )
  return answer.ok && !signal.aborted && session === account.lifetime.sessionMark()
}
