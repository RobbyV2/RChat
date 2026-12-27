import { prefixHeights, visibleRange } from '../window'

// Rows share their tallest card. Keep the grid gap in each row's estimate
// and remove it at spacer boundaries, where CSS supplies a gap itself.
export function cardRows(
  total: number,
  columns: number,
  measured: ReadonlyMap<number, number>,
  gap: number
) {
  const cols = Math.max(1, columns)
  const rows = Math.ceil(total / cols)
  const prefix = prefixHeights(
    Array.from({ length: rows }, (_, i) => (measured.get(i) ?? 212) + gap)
  )
  return {
    offset: (index: number) => prefix[Math.floor(index / cols)] ?? 0,
    range(top: number, height: number) {
      if (total <= 48) return { start: 0, end: total, before: 0, after: 0 }
      const { start, end, before, after } = visibleRange(prefix, top, height, 480)
      return {
        start: start * cols,
        end: Math.min(total, end * cols),
        before: Math.max(0, before - gap),
        after: Math.max(0, after - gap),
      }
    },
  }
}

type Detail = { key: string; loadDetails?: () => Promise<void> }

// Only the current window waits in the queue. A fast scroll must not turn a
// quick visit into a background request for every membership in the account.
export function detailQueue() {
  const started = new Set<string>()
  let waiting: readonly Detail[] = []
  let active = 0
  const pump = () => {
    while (active < 4 && waiting.length) {
      const [card, ...rest] = waiting
      waiting = rest
      if (!card.loadDetails || started.has(card.key)) continue
      started.add(card.key)
      ++active
      void card
        .loadDetails()
        .catch(() => {
          // The explicit load button offers a retry for missing details.
        })
        .finally(() => {
          --active
          pump()
        })
    }
  }
  return (next: readonly Detail[]) => {
    for (const item of next) if (!item.loadDetails) started.delete(item.key)
    waiting = next
    pump()
  }
}
