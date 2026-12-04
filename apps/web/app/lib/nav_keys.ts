// The keys that move between the channels of the server on screen: to the next or previous one,
// to the next with unread messages, and to the next that mentions you.

import type { CategoryEntry, ChannelEnding, ChannelEntry, ChannelsState } from './place/channels'

type Press = Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'>

export interface ChannelMove {
  dir: -1 | 1
  // Any text channel the list shows, or only one with something unread, or one that mentions
  // you.
  to: 'any' | 'unread' | 'mention'
}

// Alt+Up and Alt+Down move a channel; with Shift, to an unread one; with Mod too, to a mention.
export const channelMove = (e: Press): ChannelMove | null => {
  if (!e.altKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return null
  const mod = e.ctrlKey || e.metaKey
  if (mod && !e.shiftKey) return null
  const dir = e.key === 'ArrowUp' ? -1 : 1
  return { dir, to: mod ? 'mention' : e.shiftKey ? 'unread' : 'any' }
}

// Mod+/ opens the list of shortcuts.
export const shortcutsKey = (e: Press) =>
  (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key === '/'

const text = (channels: readonly ChannelEntry[]) => channels.filter(c => c.kind === 'text')

// The text channels of a list in the order it shows them. A folded category shows only the
// channel on screen; `folded` takes its other channels too.
export const listedChannels = (state: ChannelsState, folded: boolean): ChannelEntry[] => {
  const of = (category: CategoryEntry) =>
    folded || category.open ? category.channels : category.channels.filter(c => c.active)
  return [...text(state.uncategorized), ...state.categories.flatMap(c => text(of(c)))]
}

const wanted = (ending: ChannelEnding | undefined, to: ChannelMove['to']) =>
  to === 'any' ||
  (ending !== undefined &&
    !ending.muted &&
    (to === 'unread' ? ending.unread : ending.pings > 0 || ending.mentioned === true))

// The channel a move goes to from the one on screen, around the ends of the list; null when no
// other channel is one the move looks for.
export const channelAfter = (
  state: ChannelsState,
  ends: ReadonlyMap<string, ChannelEnding>,
  move: ChannelMove
): string | null => {
  const list = listedChannels(state, move.to !== 'any')
  const from = list.findIndex(c => c.active)
  for (let step = 1; step <= list.length; step += 1) {
    const at =
      (((from < 0 && move.dir < 0 ? 0 : from) + move.dir * step) % list.length) + list.length
    const channel = list[at % list.length]
    if (!channel.active && wanted(ends.get(channel.key), move.to)) return channel.key
  }
  return null
}
