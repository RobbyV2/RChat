'use client'

import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type RefObject,
} from 'react'
import { useClock } from '../../lib/client/react'
import type { HomeActor } from '../../lib/client/home_actors'
import { nextCard } from '../../lib/server_browser/catalog'
import type { BrowserCard } from '../../lib/server_browser/source'
import { cardRows, detailQueue } from '../../lib/server_browser/window'
import { ActorScope } from '../home_actors'
import { Grid, Inset } from '../layout'
import { Card } from './card'

const initial = { start: 0, end: 32, before: 0, after: 0 }
const measure = (grid: HTMLElement) => {
  const style = getComputedStyle(grid)
  return {
    cols: style.gridTemplateColumns.split(/\s+/).length,
    gap: parseFloat(style.rowGap) || 0,
    rtl: style.direction === 'rtl',
  }
}

function Space({ height }: { height: number }) {
  return height ? (
    <Inset as="li" pad="none" aria-hidden place="col-span-full" at={{ height }} />
  ) : null
}

export function CardGrid({
  items,
  byKey,
  grid,
  failure,
  online,
  custom,
}: {
  online: boolean
  custom: boolean
  items: BrowserCard[]
  byKey: ReadonlyMap<string, HomeActor>
  grid: RefObject<HTMLElement | null>
  failure(error: string | null): void
}) {
  const clock = useClock()
  const cache = useRef({ cols: 0, width: 0, heights: new Map<number, number>() })
  const pending = useRef<number | null>(null)
  const [range, setRange] = useState(initial)
  const { start, end, before, after } =
    items.length <= 48 || range.start >= items.length
      ? { start: 0, end: Math.min(items.length, 48), before: 0, after: 0 }
      : range
  const [load] = useState(detailQueue)
  useEffect(() => {
    if (!online) return
    const cancel = clock.frame(() => load(items.slice(start, end)))
    return () => {
      cancel()
      load([])
    }
  }, [online, load, items, start, end, clock])
  useLayoutEffect(() => {
    const list = grid.current
    const port = list?.closest<HTMLElement>('[data-browser-scroll]')
    if (!list || !port) return
    const focus = pending.current
    if (focus !== null) {
      const button = list.querySelector<HTMLButtonElement>(`[data-server-card="${focus}"]`)
      if (button) {
        pending.current = null
        button.focus()
      }
    }
    if (items.length <= 48) return
    let cancel: (() => void) | undefined
    // The mounted cards, columns and gaps don't change on every scroll.
    // Rebuild offsets only when this window changes or an observed box resizes.
    let rows: ReturnType<typeof cardRows> | undefined
    const measureRows = () => {
      const { cols, gap } = measure(list)
      const { heights } = cache.current
      if (cols !== cache.current.cols || list.clientWidth !== cache.current.width) {
        heights.clear()
        cache.current.cols = cols
        cache.current.width = list.clientWidth
      }
      // After a resize the first painted card may be in the middle of a new row.
      if (start % cols === 0) {
        const children = list.querySelectorAll<HTMLElement>(':scope > li[aria-posinset]')
        for (let i = 0; i < children.length; i += cols)
          heights.set((start + i) / cols, children[i].offsetHeight)
      }
      return cardRows(items.length, cols, heights, gap)
    }
    const read = () => {
      cancel = undefined
      rows ??= measureRows()
      const top = port.getBoundingClientRect().top - list.getBoundingClientRect().top
      const next = rows.range(top, port.clientHeight)
      setRange(old =>
        old.start === next.start &&
        old.end === next.end &&
        old.before === next.before &&
        old.after === next.after
          ? old
          : next
      )
    }
    const schedule = () => {
      cancel ??= clock.frame(read)
    }
    read()
    port.addEventListener('scroll', schedule, { passive: true })
    const resize = new ResizeObserver(() => {
      rows = undefined
      schedule()
    })
    resize.observe(port)
    resize.observe(list)
    for (const child of list.children) resize.observe(child)
    return () => {
      cancel?.()
      port.removeEventListener('scroll', schedule)
      resize.disconnect()
    }
  }, [items, start, end, grid, clock])

  function navigate(e: KeyboardEvent<HTMLButtonElement>) {
    if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return
    const list = grid.current
    if (!list) return
    const { cols, gap, rtl } = measure(list)
    const next = nextCard(
      e.key,
      Number(e.currentTarget.dataset.serverCard),
      cols,
      items.length,
      rtl
    )
    if (next === null) return
    e.preventDefault()
    e.stopPropagation()
    const button = list.querySelector<HTMLButtonElement>(`[data-server-card="${next}"]`)
    if (button) return button.focus()
    const port = list.closest<HTMLElement>('[data-browser-scroll]')
    if (!port) return
    const rows = cardRows(items.length, cols, cache.current.heights, gap)
    const y = rows.offset(next)
    pending.current = next
    port.scrollTop += list.getBoundingClientRect().top - port.getBoundingClientRect().top + y
    setRange(rows.range(y, port.clientHeight))
  }

  return (
    <Grid as="ul" ref={grid} cols="cards" gap="md" aria-label="Joined servers">
      <Space height={before} />
      {items.slice(start, end).map((card, i) => {
        const actor = byKey.get(card.actor)
        return actor ? (
          <ActorScope key={card.key} actor={actor}>
            <Card
              card={card}
              position={start + i}
              total={items.length}
              order={
                custom ? { previous: items[start + i - 1], next: items[start + i + 1] } : undefined
              }
              failure={failure}
              keyDown={navigate}
            />
          </ActorScope>
        ) : null
      })}
      <Space height={after} />
    </Grid>
  )
}
