'use client'

import { ChevronLeft, ChevronRight } from 'lucide-react'
import { useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from 'react'
import { labelWith } from '../lib/names'
import { fitGrid, TILE_GAP, type GridFit, type gridPages } from '../lib/voice_layout'
import { IconButton } from './controls'
import { Row, Stack } from './layout'

export function useStageBox(
  ref: RefObject<HTMLDivElement | null>,
  initial = { width: 0, height: 0 }
) {
  const [box, setBox] = useState({ ...initial, zoom: 1 })
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    const measure = () => {
      const cs = getComputedStyle(el)
      const width = el.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight)
      const height = el.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom)
      // The small gap between tiles is in rem. Match its rendered size at any text zoom.
      const zoom = parseFloat(getComputedStyle(document.documentElement).fontSize) / 16
      setBox(b =>
        b.width === width && b.height === height && b.zoom === zoom ? b : { width, height, zoom }
      )
    }
    measure()
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [ref])
  return box
}

function scrollToPage(el: HTMLDivElement | null, page: number) {
  if (!el) return
  const direction = getComputedStyle(el).direction === 'rtl' ? -1 : 1
  el.scrollLeft = direction * page * el.clientWidth
}

export function VoicePages<T>({
  tiles,
  pages,
  firstTile,
  stageBox,
  renderTile,
}: {
  tiles: readonly T[]
  pages: ReturnType<typeof gridPages>
  firstTile: RefObject<number>
  stageBox: { width: number; height: number }
  renderTile: (tile: T, fit: GridFit) => ReactNode
}) {
  const scroller = useRef<HTMLDivElement>(null)
  const box = useStageBox(scroller, stageBox)
  const { count, size } = pages
  const [page, setPage] = useState(() => Math.min(count - 1, Math.floor(firstTile.current / size)))
  const current = Math.min(count - 1, page)

  // Keep the same participant in view when the phone rotates or the last page empties.
  useLayoutEffect(() => {
    const el = scroller.current
    if (!el || !el.clientWidth) return
    const next = Math.min(count - 1, Math.floor(firstTile.current / size))
    scrollToPage(el, next)
    setPage(next)
  }, [box.width, count, size, firstTile])

  const status = labelWith`Page ${current + 1} of ${count}`
  const indexes = Array.from({ length: count }, (_, i) => i)
  const { zoom } = box
  const tileGap = TILE_GAP * zoom
  // Allow 48 px for the caption, a 44 px target per page and the 6 px gaps at this scale.
  const numbersFit = (48 + count * 50) * zoom <= box.width
  return (
    <Stack gap="md" place="h-full min-h-0">
      <div
        ref={scroller}
        role="region"
        aria-label="Call participant pages"
        onScroll={e => {
          const el = e.currentTarget
          if (!el.clientWidth) return
          const next = Math.min(count - 1, Math.round(Math.abs(el.scrollLeft) / el.clientWidth))
          if (next === current) return
          firstTile.current = next * size
          setPage(next)
        }}
        className="flex min-h-0 w-full flex-1 snap-x snap-mandatory overflow-x-auto overscroll-x-contain scrollbar-none"
      >
        {indexes.map(i => {
          const start = i * size
          const end = Math.min(tiles.length, start + size)
          const fit =
            box.width > 0 && Math.abs(i - current) <= 1
              ? fitGrid(end - start, box.width, box.height, tileGap, 0)
              : null
          return (
            <Row
              key={i}
              gap="none"
              justify="center"
              inert={i !== current}
              place="h-full w-full min-w-0 shrink-0"
              look="snap-start"
            >
              {fit && (
                <Row
                  gap="sm"
                  justify="center"
                  wrap
                  place="w-full"
                  at={{ maxWidth: fit.cols * fit.width + (fit.cols - 1) * tileGap }}
                >
                  {tiles.slice(start, end).map(t => renderTile(t, fit))}
                </Row>
              )}
            </Row>
          )
        })}
      </div>
      <Row gap="xs" justify="center" place="shrink-0" role="group" aria-label="Participant pages">
        {numbersFit ? (
          <>
            <span aria-hidden className="text-sm text-on-surface-variant">
              Pages
            </span>
            {indexes.map(i => (
              <IconButton
                key={i}
                size="sm"
                glyph={<span className="text-sm font-medium tabular-nums">{i + 1}</span>}
                label={labelWith`Page ${i + 1} of ${count}`}
                aria-current={i === current ? 'page' : undefined}
                onClick={() => scrollToPage(scroller.current, i)}
              />
            ))}
            <span role="status" className="sr-only">
              {status}
            </span>
          </>
        ) : (
          <>
            <IconButton
              icon={ChevronLeft}
              label="Previous page"
              disabled={current === 0}
              onClick={() => scrollToPage(scroller.current, current - 1)}
            />
            <span role="status" className="text-sm text-on-surface-variant tabular-nums">
              {status}
            </span>
            <IconButton
              icon={ChevronRight}
              label="Next page"
              disabled={current === count - 1}
              onClick={() => scrollToPage(scroller.current, current + 1)}
            />
          </>
        )}
      </Row>
    </Stack>
  )
}
