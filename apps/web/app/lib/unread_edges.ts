export type UnreadTarget = 'message' | 'mention'
export type Direction = 'top' | 'bottom'
export interface UnreadBounds<T> {
  row: T
  kind: UnreadTarget
  top: number
  bottom: number
}

export function indexUnread<T>(rows: UnreadBounds<T>[]) {
  const all = rows.sort((a, b) => a.top - b.top)
  return { all, mentions: all.filter(r => r.kind === 'mention') }
}

// Each row occupies its own line. Find the nearest fully clipped row in visual order.
function clipped<T>(rows: UnreadBounds<T>[], boundary: number, side: Direction) {
  let lo = 0
  let hi = rows.length
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2)
    const before = side === 'top' ? rows[mid].bottom <= boundary : rows[mid].top < boundary
    if (before) lo = mid + 1
    else hi = mid
  }
  return rows[side === 'top' ? lo - 1 : lo] ?? null
}

export function unreadEdges<T>(
  { all, mentions }: ReturnType<typeof indexUnread<T>>,
  top: number,
  height: number
) {
  if (height <= 0) return { top: null, bottom: null }
  const below = top + height
  return {
    top: clipped(mentions, top, 'top') ?? clipped(all, top, 'top'),
    bottom: clipped(mentions, below, 'bottom') ?? clipped(all, below, 'bottom'),
  }
}

export function unreadTarget(unread: boolean, mentioned: boolean, muted = false) {
  if (muted) return undefined
  if (mentioned) return 'mention'
  if (unread) return 'message'
}
