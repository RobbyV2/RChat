import type { Notice } from './types'

// Replies only this account sees ("notices" on the wire): an automation's `notify`, or what a
// press came to while no connection was open. The newest unseen ones show at the end of their
// channel, at most `SHOWN` there.

export const SHOWN = 20

export interface OnlyYou {
  items: Record<number, Notice>
  loaded: boolean
}

export const onlyYouEmpty = (): OnlyYou => ({ items: {}, loaded: false })

export const takeNotices = (o: OnlyYou, list: readonly Notice[]): OnlyYou => ({
  items: { ...o.items, ...Object.fromEntries(list.map(n => [n.id, n])) },
  loaded: true,
})

export const markSeen = (o: OnlyYou, ids: readonly number[]): OnlyYou => {
  const items = { ...o.items }
  for (const id of ids) if (items[id]) items[id] = { ...items[id], seen: true }
  return { ...o, items }
}

// The unseen notices of channel `channelId`, oldest first, the newest `SHOWN`.
export const inChannel = (o: OnlyYou, channelId: number): Notice[] =>
  Object.values(o.items)
    .filter(n => !n.seen && n.channel_id === channelId)
    .sort((a, b) => a.id - b.id)
    .slice(-SHOWN)

// Every unseen notice, newest first.
export const unseenNotices = (o: OnlyYou): Notice[] =>
  Object.values(o.items)
    .filter(n => !n.seen)
    .sort((a, b) => b.id - a.id)
