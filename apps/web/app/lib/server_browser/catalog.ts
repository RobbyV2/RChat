import { topicKey, type VisibleBlock } from './preview'

export type Source = 'hosted' | 'peer'

export interface Listing {
  key: string
  actor: string
  source: Source
  title: string
  account: string
  folder: { key: string; name: string } | null
  blocks: readonly VisibleBlock[]
  channels: readonly string[]
  unread: boolean
  pings: number
  muted: boolean
  voice: number
  pinned: boolean
  hidden: boolean
  lastVisit: number | null
}

export type Focus = 'all' | 'unread' | 'mentions' | 'voice' | 'muted' | 'pinned' | 'hidden'
export type Order = 'rail' | 'name' | 'unread' | 'recent'
export interface Filter {
  text: string
  focus: Focus
  actor: string | null
  source: Source | null
  folder: string | null
  topic: string | null
  order: Order
}

export const clearFilter: Filter = {
  focus: 'all',
  text: '',
  source: null,
  actor: null,
  folder: null,
  topic: null,
  order: 'rail',
}

const fold = (value: string) => topicKey(value).normalize('NFD').replace(/\p{M}/gu, '')

function indexRow<T extends Listing>(value: T) {
  const search = [value.title, value.account, value.folder?.name ?? '', ...value.channels]
  const tags = new Set<string>()
  for (const b of value.blocks) {
    switch (b.kind) {
      case 'about':
      case 'note':
        search.push(b.text)
        break
      case 'topics':
        for (const tag of b.tags) {
          search.push(tag)
          tags.add(topicKey(tag))
        }
        break
    }
  }
  return { value, text: search.map(fold).join('\n'), tags }
}

function matches(s: Listing, focus: Focus) {
  switch (focus) {
    case 'all':
    case 'hidden':
      return true
    case 'unread':
      return s.unread || s.pings > 0
    case 'mentions':
      return s.pings > 0
    case 'voice':
      return s.voice > 0
    case 'muted':
      return s.muted
    case 'pinned':
      return s.pinned
  }
}

const byUnread = (a: Listing, b: Listing) =>
  b.pings - a.pings || Number(b.unread) - Number(a.unread)

function orderBy(order: Order, compare: (a: string, b: string) => number) {
  return (a: Listing, b: Listing) => {
    if (a.pinned !== b.pinned) return a.pinned ? -1 : 1
    switch (order) {
      case 'rail':
        return 0
      case 'name':
        return compare(a.title, b.title) || compare(a.account, b.account)
      case 'unread':
        return byUnread(a, b)
      case 'recent':
        return (b.lastVisit ?? -1) - (a.lastVisit ?? -1)
    }
  }
}

// Only viewer-facing words enter the index. Hidden cards and their labels stay out of
// the normal filters. Each identity has its own server and folder keys.
export function catalog<T extends Listing>(list: readonly T[]) {
  const compare = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' }).compare
  const rows = list.map(indexRow)
  return (filter: Filter) => {
    const terms = fold(filter.text.slice(0, 240)).split(/\s+/u).filter(Boolean)
    const items: T[] = []
    const actors = new Map<string, string>()
    const folders = new Map<string, string>()
    const topics = new Map<string, string>()
    const hidden = filter.focus === 'hidden'
    for (const { value, tags, text } of rows) {
      if (value.hidden !== hidden) continue
      if (filter.source && value.source !== filter.source) continue
      actors.set(value.actor, value.account)
      if (filter.actor && value.actor !== filter.actor) continue
      if (value.folder) folders.set(value.folder.key, value.folder.name)
      if (filter.folder && value.folder?.key !== filter.folder) continue
      for (const b of value.blocks) {
        if (b.kind === 'topics') for (const tag of b.tags) topics.set(topicKey(tag), tag)
      }
      if (filter.topic && !tags.has(filter.topic)) continue
      if (!matches(value, filter.focus) || !terms.every(term => text.includes(term))) continue
      items.push(value)
    }
    items.sort(orderBy(filter.order, compare))
    return { items, actors, folders, topics }
  }
}

export function nextCard(key: string, at: number, cols: number, total: number, rtl: boolean) {
  if (at < 0 || at >= total || cols < 1) return null
  const column = at % cols
  switch (key) {
    case 'Home':
      return 0
    case 'End':
      return total - 1
    case 'ArrowLeft':
    case 'ArrowRight': {
      const step = (key === 'ArrowLeft') !== rtl ? -1 : 1
      if (column + step < 0 || column + step >= cols) return at
      return Math.min(at + step, total - 1)
    }
    case 'ArrowDown':
      return at - column + cols < total ? Math.min(at + cols, total - 1) : at
    case 'ArrowUp':
      return at < cols ? at : at - cols
    default:
      return null
  }
}
