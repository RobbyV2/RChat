import type { Notice } from './types'

// Replies only this account sees ("notices" on the wire): an automation's `notify`, or what a
// press came to while no connection was open. A channel shows its newest `SHOWN` unseen replies.

export const SHOWN = 20

export interface OnlyYou {
  items: Record<number, Notice>
  loaded: boolean
}

export const onlyYouEmpty = (): OnlyYou => ({ items: {}, loaded: false })

export const takeNotices = (o: OnlyYou, list: readonly Notice[]): OnlyYou => {
  const items = { ...o.items }
  for (const notice of list) {
    // A delayed page or socket replay cannot undo a dismissal.
    if (!items[notice.id]?.seen || notice.seen) items[notice.id] = notice
  }
  return { items, loaded: true }
}

export const markSeen = (o: OnlyYou, ids: readonly number[]): OnlyYou => {
  const items = { ...o.items }
  for (const id of ids) if (items[id] && !items[id].seen) items[id] = { ...items[id], seen: true }
  return { ...o, items }
}

// The unseen notices of channel `channelId`, oldest first, the newest `SHOWN`.
export const inChannel = (o: OnlyYou, channelId: number): Notice[] =>
  Object.values(o.items)
    .filter(n => !n.seen && n.channel_id === channelId)
    .sort((a, b) => a.created_at - b.created_at || a.id - b.id)
    .slice(-SHOWN)

// Both inputs are oldest first. Public message indices stay unchanged. A reply goes
// before the next strictly later message, or at the end. Wait for the right page
// if its time is outside loaded history.
export function noticeGaps<M, N extends { ts: number }>(
  messages: readonly M[],
  timeOf: (message: M) => number,
  replies: readonly N[],
  older: boolean,
  newer: boolean
) {
  const gaps = new Map<number, N[]>()
  let i = 0
  for (const reply of replies) {
    if (older && messages.length && reply.ts < timeOf(messages[0])) continue
    if (newer && (!messages.length || reply.ts > timeOf(messages[messages.length - 1]))) break
    while (i < messages.length && timeOf(messages[i]) <= reply.ts) i++
    const group = gaps.get(i)
    if (group) group.push(reply)
    else gaps.set(i, [reply])
  }
  return gaps
}

// Every unseen notice, newest first.
export const unseenNotices = (o: OnlyYou): Notice[] =>
  Object.values(o.items)
    .filter(n => !n.seen)
    .sort((a, b) => b.id - a.id)
