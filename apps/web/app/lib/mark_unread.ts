// Mark Unread, for every place: the position a conversation is read up to moves back to just
// before a chosen message, and the open view keeps that line while the reader stays. Ordinary
// read marks move forward again once the reader reaches a message that came after the move, or
// once they leave the conversation.

// The read position that makes `chosen` the first unread message among `rows` (oldest first):
// the newest readable row before it, else just below it.
export const markUnreadFrom = <T>(
  rows: readonly T[],
  chosen: number,
  at: (row: T) => number,
  readable: (row: T) => boolean = () => true
): number => {
  let before = chosen - 1
  for (const r of rows) {
    const n = at(r)
    if (n >= chosen) break
    if (readable(r)) before = n
  }
  return Math.min(before, chosen - 1)
}

export interface UnreadHolds {
  // Keeps `scope` unread up to `latest`, the newest message the reader had when marking.
  hold: (scope: string, latest: number) => void
  // Whether a read mark up to `upTo` may be stored: never inside a hold. Reaching past the hold
  // ends it.
  allows: (scope: string, upTo: number) => boolean
  held: (scope: string) => boolean
  // The reader left the conversation.
  release: (scope: string) => void
}

export const unreadHolds = (): UnreadHolds => {
  const holds = new Map<string, number>()
  return {
    hold: (scope, latest) => void holds.set(scope, latest),
    allows: (scope, upTo) => {
      const latest = holds.get(scope)
      if (latest === undefined) return true
      if (upTo <= latest) return false
      holds.delete(scope)
      return true
    },
    held: scope => holds.has(scope),
    release: scope => void holds.delete(scope),
  }
}
