// Offsets use the same UTF-16 units as a textarea selection. Keep the full
// code point inside the replacement if either half of a surrogate pair differs.
export function textChange(base: string, next: string) {
  const length = Math.min(base.length, next.length)
  let prefix = 0
  let suffix = 0
  while (prefix < length && base[prefix] === next[prefix]) prefix++
  while (suffix < length && base.at(-1 - suffix) === next.at(-1 - suffix)) suffix++
  const last = base.charCodeAt(prefix - 1)
  if (last >= 0xd800 && last <= 0xdbff) prefix--
  const first = base.charCodeAt(base.length - suffix)
  if (first >= 0xdc00 && first <= 0xdfff) suffix--
  // Include the whole ambiguous region when repeated text matches on both
  // sides. Do not guess which copy a writer meant to insert or remove.
  const start = Math.min(prefix, length - suffix)
  const tail = Math.min(suffix, length - prefix)
  return { start, end: base.length - tail, text: next.slice(start, next.length - tail) }
}

// Treat multiple changes on one side as one span. null asks for a human
// decision, including for two insertions with no unambiguous ordering.
export function mergeText(base: string, mine: string, theirs: string): string | null {
  if (mine === theirs || theirs === base) return mine
  if (mine === base) return theirs
  const [left, right] = [textChange(base, mine), textChange(base, theirs)].sort(
    (a, b) => a.start - b.start
  )
  if (left.end > right.start) return null
  if (left.end === right.start && (left.start === left.end || right.start === right.end))
    return null
  return (
    base.slice(0, left.start) +
    left.text +
    base.slice(left.end, right.start) +
    right.text +
    base.slice(right.end)
  )
}
