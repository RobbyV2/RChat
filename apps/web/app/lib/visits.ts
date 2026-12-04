// The places the reader viewed, for the keys that go back and forward through them: newest last,
// at most `VISITS_KEPT`. Noting a place moves forward from where the list is, and drops what was
// ahead; noting the place the list is at changes nothing, so going back to a place and arriving
// there keeps the places ahead of it.

export const VISITS_KEPT = 50

export const visitList = <T>(same: (a: T, b: T) => boolean) => {
  let list: T[] = []
  let at = -1
  return {
    note: (visit: T) => {
      if (at >= 0 && same(list[at], visit)) return
      list = [...list.slice(0, at + 1), visit].slice(-VISITS_KEPT)
      at = list.length - 1
    },
    back: (): T | null => (at > 0 ? list[--at] : null),
    forward: (): T | null => (at < list.length - 1 ? list[++at] : null),
    current: (): T | null => list[at] ?? null,
  }
}
