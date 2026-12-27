import type { MemberEntry, MemberItem } from '../lib/place/members'
import { prefixHeights } from '../lib/window'

// A heading or a one-line member takes h-10. A chip or a note adds h-4.
// Zoom changes those lengths, but the paging sentinel is always one pixel.
export const memberLines = (entry: MemberEntry) => Number(!!entry.chip) + Number(!!entry.note)
export const MEMBER_HEIGHT = ['h-10', 'h-14', 'h-18'] as const

export function memberOffsets(items: MemberItem[], line: number) {
  return prefixHeights(
    items.map(item => {
      if (item.kind === 'more') return 1
      return (2.5 + (item.kind === 'head' ? 0 : memberLines(item.entry))) * line
    })
  )
}
