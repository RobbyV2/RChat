'use client'

import { ArrowDown, ArrowUp } from 'lucide-react'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import {
  indexUnread,
  unreadEdges,
  type Direction,
  type UnreadBounds,
  type UnreadTarget,
} from '../lib/unread_edges'
import { tooltipText } from '../lib/controls'
import { time } from '../lib/platform/time'
import type { Cancel } from '../lib/clock'
import { Button } from './controls'

const empty = { top: null, bottom: null }
type Edges = ReturnType<typeof unreadEdges<HTMLElement>>
const labels = {
  top: { message: 'New messages above', mention: 'New mentions above' },
  bottom: { message: 'New messages below', mention: 'New mentions below' },
} as const

// The first child is the existing scroll area. Edge buttons live outside its click and drag handlers.
export function UnreadEdges({
  children,
  fill = false,
  rail = false,
  enabled = true,
}: {
  children: ReactNode
  fill?: boolean
  rail?: boolean
  enabled?: boolean
}) {
  const frame = useRef<HTMLDivElement>(null)
  const current = useRef<Edges>(empty)
  const updateNow = useRef<(() => void) | null>(null)
  const restoreFocus = useRef<{ button: HTMLButtonElement; row: HTMLElement } | null>(null)
  const [visible, setVisible] = useState<Record<Direction, UnreadTarget | null>>(empty)
  useEffect(() => {
    const scroller = frame.current?.firstElementChild
    if (!(scroller instanceof HTMLElement)) return
    let scheduled: Cancel | null = null
    let dirty = true
    let room = true
    let index = indexUnread<HTMLElement>([])
    const measure = () => {
      scheduled = null
      if (dirty) {
        // On the rail each arrow has a row of its own. Keep a tile reachable even
        // with both directions showing. Measure the frame before the arrows take space.
        if (rail) {
          const tile = scroller.querySelector<HTMLElement>('[data-home-button]')
          room = (frame.current?.clientHeight ?? 0) >= 3 * Math.max(44, tile?.offsetHeight ?? 0)
        }
        const origin =
          scroller.getBoundingClientRect().top + scroller.clientTop - scroller.scrollTop
        const rows: UnreadBounds<HTMLElement>[] = []
        for (const row of scroller.querySelectorAll<HTMLElement>('[data-unread-target]')) {
          const box = row.getBoundingClientRect()
          const kind = row.dataset.unreadTarget
          if (
            box.height &&
            box.width &&
            (kind === 'message' || kind === 'mention') &&
            !row.closest('[inert],[aria-hidden="true"]') &&
            getComputedStyle(row).visibility === 'visible'
          )
            rows.push({ row, kind, top: box.top - origin, bottom: box.bottom - origin })
        }
        index = indexUnread(rows)
        dirty = false
      }
      const edges = room ? unreadEdges(index, scroller.scrollTop, scroller.clientHeight) : empty
      const previous = current.current
      current.current = edges
      const top = edges.top?.kind ?? null
      const bottom = edges.bottom?.kind ?? null
      if ((previous.top?.kind ?? null) !== top || (previous.bottom?.kind ?? null) !== bottom)
        setVisible({ top, bottom })
    }
    const schedule = () => {
      scheduled ??= time().frame(measure)
    }
    const refresh = () => {
      dirty = true
      schedule()
    }
    const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(refresh)
    const observeChildren = () => {
      resize?.disconnect()
      resize?.observe(scroller)
      for (const child of scroller.children) resize?.observe(child)
    }
    observeChildren()
    const mutations = new MutationObserver(changes => {
      if (changes.some(c => c.type === 'childList' && c.target === scroller)) observeChildren()
      refresh()
    })
    mutations.observe(scroller, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['data-unread-target', 'hidden', 'inert', 'aria-hidden', 'class', 'style'],
    })
    scroller.addEventListener('scroll', schedule, { passive: true })
    updateNow.current = () => {
      scheduled?.()
      measure()
    }
    measure()
    return () => {
      updateNow.current = null
      mutations.disconnect()
      resize?.disconnect()
      scroller.removeEventListener('scroll', schedule)
      scheduled?.()
    }
  }, [enabled, rail])
  useEffect(() => {
    const pending = restoreFocus.current
    if (pending && !pending.button.isConnected) {
      if (document.activeElement === document.body && pending.row.isConnected)
        pending.row.focus({ preventScroll: true })
      restoreFocus.current = null
    }
  }, [visible])

  const jump = (direction: Direction, button: HTMLButtonElement) => {
    updateNow.current?.()
    const row = current.current[direction]?.row
    const scroller = frame.current?.firstElementChild
    if (!(scroller instanceof HTMLElement) || !row || !scroller.contains(row)) return
    const box = row.getBoundingClientRect()
    scroller.scrollTop +=
      box.top -
      scroller.getBoundingClientRect().top -
      scroller.clientTop -
      (scroller.clientHeight - box.height) / 2
    if (button.matches(':focus-visible')) restoreFocus.current = { button, row }
  }
  if (!enabled) return children
  return (
    <div
      ref={frame}
      data-unread-edges=""
      className={`relative flex min-h-0 flex-col ${fill ? 'flex-1' : ''}`}
    >
      {children}
      {(['top', 'bottom'] as const).map(direction => {
        const kind = visible[direction]
        if (!kind) return null
        const label = labels[direction][kind]
        return (
          <div
            key={direction}
            className={
              rail
                ? `flex shrink-0 justify-center ${direction === 'top' ? 'order-first' : ''}`
                : `@container/unread-notice pointer-events-none absolute inset-x-0 z-raised flex justify-center ${direction === 'top' ? 'top-1' : 'bottom-1'}`
            }
          >
            <Button
              data-unread-edge={direction}
              {...(rail ? tooltipText(label) : {})}
              variant={kind === 'mention' ? 'filled-danger' : 'filled'}
              icon={direction === 'top' ? ArrowUp : ArrowDown}
              raised={!rail}
              label={label}
              onClick={event => jump(direction, event.currentTarget)}
              place="pointer-events-auto"
            >
              {rail ? (
                <span className="sr-only">{label}</span>
              ) : (
                <span data-unread-label>
                  {kind === 'mention' ? 'New mentions' : 'New messages'}
                </span>
              )}
            </Button>
          </div>
        )
      })}
    </div>
  )
}
