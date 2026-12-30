'use client'

import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react'
import { ArrowDown, LoaderCircle } from 'lucide-react'
import type { Cancel } from '../lib/clock'
import { useStore, type Focus } from '../lib/store'
import {
  EDITABLE,
  FOLLOWING,
  nearBottom,
  pillStep,
  placed,
  scrolled,
  upKey,
  userScrolling,
  type Follow,
  type Pill,
  type PillEvent,
} from '../lib/follow'
import { time } from '../lib/platform/time'
import { inForeground } from '../lib/platform/notifications'
import { Surface } from './layout'
import { Button } from './controls'
import { FUNCTIONAL } from '../lib/motion/functional'

const KEYBOARD_MIN = 120

export default function ViewportHeight() {
  useEffect(() => {
    const vv = window.visualViewport
    if (!vv) return
    const root = document.documentElement
    let last = 0
    let frame: Cancel | undefined
    const sync = () => {
      frame = undefined
      const width = root.clientWidth
      const height = root.clientHeight
      if (!width || !height) return
      // On rotation or unfolding the scale can lag behind the visual dimensions.
      // Undo only the zoom visible in the width so it cannot enlarge the app.
      const visible =
        vv.width > 0 && vv.height > 0 && vv.width <= width + 1
          ? Math.round((vv.height * width) / vv.width)
          : height
      const keyboard = height - visible > KEYBOARD_MIN
      const h = keyboard ? visible : height
      root.toggleAttribute('data-keyboard', keyboard)
      // CSS tracks the browser bars and rotation even between resize events.
      if (keyboard) root.style.setProperty('--app-height', `min(100dvh, ${h}px)`)
      else root.style.removeProperty('--app-height')
      if (h === last) return
      const grew = last > 0 && h > last
      const shrank = last > 0 && h < last
      last = h
      if (grew && root.scrollHeight <= height + 1) window.scrollTo(0, 0)
      const active = document.activeElement
      if (keyboard && shrank && active instanceof HTMLElement && active.matches(EDITABLE))
        active.scrollIntoView({ block: 'nearest' })
    }
    const resize = () => {
      frame ??= time().frame(sync)
    }
    sync()
    vv.addEventListener('resize', resize)
    window.addEventListener('resize', resize)
    window.addEventListener('pageshow', resize)
    return () => {
      frame?.()
      vv.removeEventListener('resize', resize)
      window.removeEventListener('resize', resize)
      window.removeEventListener('pageshow', resize)
      root.removeAttribute('data-keyboard')
      root.style.removeProperty('--app-height')
    }
  }, [])
  return null
}

export const ROW = '[data-row]'

// Paging and resize anchoring share the same message order. Keep the nodes, never
// their dimensions: an image can change a row's height without changing the list.
const rowLists = new WeakMap<HTMLElement, () => NodeListOf<HTMLElement>>()

function watchRows(el: HTMLElement) {
  if (typeof MutationObserver !== 'function') return
  let rows: NodeListOf<HTMLElement> | undefined
  const changes = new MutationObserver(() => {
    rows = undefined
  })
  changes.observe(el, { childList: true, subtree: true, attributeFilter: ['data-row'] })
  rowLists.set(el, () => {
    // A layout effect may read the list before the observer callback runs.
    if (changes.takeRecords().length) rows = undefined
    return (rows ??= el.querySelectorAll<HTMLElement>(ROW))
  })
  return () => {
    changes.disconnect()
    rowLists.delete(el)
  }
}

const rowsOf = (el: HTMLElement) => rowLists.get(el)?.() ?? el.querySelectorAll<HTMLElement>(ROW)

const offsetIn = (el: HTMLElement, id: number) => {
  const node = el.querySelector(`[data-row][data-mid="${id}"]`)
  return node ? node.getBoundingClientRect().top - el.getBoundingClientRect().top : null
}

const firstVisible = (el: HTMLElement) => {
  const box = el.getBoundingClientRect()
  const rows = rowsOf(el)
  let lo = 0
  let hi = rows.length
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    if (rows[mid].getBoundingClientRect().bottom > box.top) hi = mid
    else lo = mid + 1
  }
  const node = rows[lo]
  if (!node) return null
  return { id: Number(node.dataset.mid), top: node.getBoundingClientRect().top - box.top }
}

export function useChatScroll(opts: {
  list: RefObject<HTMLElement | null>
  content: RefObject<HTMLElement | null>
  scope: string | null
  count: number
  lastId: number | undefined
  stale: boolean
  focus: boolean
  detached: boolean
  outCount: number
  onBottom: () => void
}) {
  const { list, content, scope, count, lastId, stale, focus, detached, outCount } = opts
  const setAtBottom = useStore(s => s.setAtBottom)
  const [pill, setPill] = useState<Pill>({ scope, ready: null, left: null })
  const step = useCallback((e: PillEvent) => setPill(p => pillStep(p, e)), [])
  if (pill.scope !== scope) setPill(p => pillStep(p, { kind: 'scope', scope }))
  const follow = useRef<Follow>(FOLLOWING)
  const anchor = useRef<{ id: number; top: number } | null>(null)
  const input = useRef({ touching: false, at: -Infinity })
  const sent = useRef<{ scope: string | null; n: number }>({ scope: null, n: 0 })
  const live = useRef({ ...opts, positioned: false })
  const positioned = scope !== null && pill.ready === scope

  useLayoutEffect(() => {
    live.current = { ...opts, positioned }
  })

  const initializedScope = useRef<string | null | undefined>(undefined)
  useLayoutEffect(() => {
    if (initializedScope.current === scope) return
    initializedScope.current = scope
    follow.current = FOLLOWING
    anchor.current = null
    if (scope) setAtBottom(scope, true)
  }, [scope, setAtBottom])

  const apply = useCallback(
    (next: Follow) => {
      const prev = follow.current
      follow.current = next
      const key = live.current.scope
      if (next.following === prev.following || !key) return
      setAtBottom(key, next.following)
      step({
        kind: 'follow',
        scope: key,
        following: next.following,
        lastId: live.current.lastId ?? 0,
      })
    },
    [setAtBottom, step]
  )

  const settle = useCallback(() => {
    const el = list.current
    if (!el || !live.current.scope) return
    apply(placed(el, live.current.detached))
    anchor.current = firstVisible(el)
    if (nearBottom(el) && inForeground()) live.current.onBottom()
  }, [list, apply])

  const toBottom = useCallback(() => {
    const el = list.current
    if (!el) return
    el.scrollTop = el.scrollHeight
    settle()
    step({ kind: 'bottom' })
  }, [list, settle, step])

  useLayoutEffect(() => {
    const el = list.current
    if (!el || !scope || positioned || !count || stale) return
    if (!focus) {
      const divider = el.querySelector<HTMLElement>('[data-divider]')
      el.scrollTop = divider
        ? Math.max(
            0,
            divider.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop - 96
          )
        : el.scrollHeight
      settle()
    }
    step({ kind: 'ready', scope })
  }, [list, scope, positioned, count, stale, focus, settle, step])

  useLayoutEffect(() => {
    const grew = sent.current.scope === scope && outCount > sent.current.n
    sent.current = { scope, n: outCount }
    const el = list.current
    if (!el || !positioned || focus || detached) return
    if (grew && !follow.current.following) apply({ following: true, top: el.scrollTop })
    if (follow.current.following) el.scrollTop = el.scrollHeight
  }, [list, positioned, scope, count, lastId, outCount, focus, detached, apply])

  useEffect(() => {
    const el = list.current
    const inner = content.current
    if (!el || !inner) return
    const stopWatching = watchRows(el)
    const ro = new ResizeObserver(() => {
      const cur = live.current
      if (!cur.positioned) return
      if (follow.current.following && !cur.detached) {
        el.scrollTop = el.scrollHeight
        return
      }
      const a = anchor.current
      const top = a ? offsetIn(el, a.id) : null
      if (a && top !== null && Math.abs(top - a.top) >= 1) el.scrollTop += top - a.top
    })
    ro.observe(el)
    ro.observe(inner)
    // Programmatic scrolling can continue behind another window. A short list
    // might never scroll again when focus returns.
    const resume = () => {
      const cur = live.current
      if (cur.positioned && !cur.stale && !cur.detached && inForeground() && nearBottom(el))
        cur.onBottom()
    }
    window.addEventListener('focus', resume)
    document.addEventListener('visibilitychange', resume)
    const mark = () => {
      input.current.at = time().elapsed()
    }
    const onWheel = (e: WheelEvent) => {
      if (e.deltaY < 0) mark()
    }
    const onKey = (e: KeyboardEvent) => {
      if (upKey(e.key, e.shiftKey)) mark()
    }
    const onTouch = (e: TouchEvent) => {
      input.current.touching = e.type !== 'touchend' && e.type !== 'touchcancel'
      mark()
    }
    const onPointer = (e: PointerEvent) => {
      if (e.target === el) mark()
    }
    el.addEventListener('wheel', onWheel, { passive: true })
    el.addEventListener('keydown', onKey)
    el.addEventListener('pointerdown', onPointer)
    for (const t of ['touchstart', 'touchmove', 'touchend', 'touchcancel'] as const)
      el.addEventListener(t, onTouch, { passive: true })
    return () => {
      stopWatching?.()
      ro.disconnect()
      window.removeEventListener('focus', resume)
      document.removeEventListener('visibilitychange', resume)
      el.removeEventListener('wheel', onWheel)
      el.removeEventListener('keydown', onKey)
      el.removeEventListener('pointerdown', onPointer)
      for (const t of ['touchstart', 'touchmove', 'touchend', 'touchcancel'] as const)
        el.removeEventListener(t, onTouch)
    }
  }, [list, content, scope])

  const onScroll = useCallback(() => {
    const el = list.current
    const cur = live.current
    if (!el || !cur.scope || !cur.positioned) return
    const { touching, at } = input.current
    apply(scrolled(follow.current, el, userScrolling(touching, at, time().elapsed()), cur.detached))
    anchor.current = firstVisible(el)
    if (nearBottom(el) && inForeground()) cur.onBottom()
  }, [list, apply])

  return {
    positioned,
    leftAt: pill.scope === scope ? pill.left : null,
    settle,
    toBottom,
    onScroll,
  }
}

export function useScrollAnchor(
  ref: RefObject<HTMLElement | null>,
  firstId: number | undefined,
  busy = false
) {
  const anchor = useRef<{ id: number; top: number } | null>(null)
  useLayoutEffect(() => {
    const el = ref.current
    const a = anchor.current
    if (!el || !a) return
    const top = offsetIn(el, a.id)
    if (top === null) return
    anchor.current = null
    el.scrollTop += top - a.top
  }, [ref, firstId])
  useLayoutEffect(() => {
    if (!busy) anchor.current = null
  }, [busy])
  return useCallback(() => {
    const el = ref.current
    if (el) anchor.current = firstVisible(el)
  }, [ref])
}

// `lower`: below the new messages banner.
export function OlderLoading({
  newer = false,
  lower = false,
}: {
  newer?: boolean
  lower?: boolean
}) {
  return (
    <div
      className={`pointer-events-none absolute inset-x-0 z-raised flex justify-center ${newer ? 'bottom-2' : lower ? 'top-14' : 'top-2'}`}
    >
      <Surface
        role="status"
        as="span"
        pad="md"
        inset="chip"
        gap="xs"
        row
        tone="high"
        radius="full"
        elevation={1}
        text="xs"
        ink="muted"
      >
        <LoaderCircle size={14} className={FUNCTIONAL.spin} />
        {newer ? 'Loading newer messages' : 'Loading older messages'}
      </Surface>
    </div>
  )
}

const EDGE_MARGIN = 200

export function EdgeSentinel({
  root,
  edge,
  onVisible,
}: {
  root: RefObject<HTMLElement | null>
  edge: 'top' | 'bottom'
  onVisible: () => void
}) {
  const ref = useRef<HTMLDivElement>(null)
  const latest = useRef(onVisible)
  useEffect(() => {
    latest.current = onVisible
  })
  useEffect(() => {
    const el = ref.current
    const scroller = root.current
    if (!el || !scroller) return
    const margin = edge === 'top' ? `${EDGE_MARGIN}px 0px 0px 0px` : `0px 0px ${EDGE_MARGIN}px 0px`
    const observer = new IntersectionObserver(
      entries => {
        if (entries.some(e => e.isIntersecting)) latest.current()
      },
      { root: scroller, rootMargin: margin }
    )
    observer.observe(el)
    return () => observer.disconnect()
  }, [root, edge])
  return <div ref={ref} aria-hidden className="h-px" />
}

const scrollToMessage = (list: HTMLElement, id: number | null) => {
  if (id === null) {
    list.scrollTop = list.scrollHeight
    return true
  }
  const rows = [...rowsOf(list)]
  const node = rows.find(r => Number(r.dataset.mid) >= id) ?? rows[rows.length - 1]
  if (!node) return false
  const box = list.getBoundingClientRect()
  const at = node.getBoundingClientRect()
  list.scrollTop += at.top - box.top - Math.max(0, (list.clientHeight - at.height) / 2)
  return true
}

export function useFocusMessage(
  list: RefObject<HTMLElement | null>,
  key: string | null,
  focus: Focus | undefined,
  deps: unknown,
  settle: () => void
) {
  const clearFocus = useStore(s => s.clearFocus)
  const [flash, setFlash] = useState<number | null>(null)
  const after = useRef(settle)
  useEffect(() => {
    after.current = settle
  })
  useLayoutEffect(() => {
    const el = list.current
    if (!el || !key || !focus) return
    if (!scrollToMessage(el, focus.id)) return
    clearFocus(key)
    after.current()
    if (focus.flash && focus.id !== null) setFlash(focus.id)
  }, [list, key, focus, deps, clearFocus])
  useEffect(() => {
    if (flash === null) return
    const t = time().after(2200, () => setFlash(null))
    return () => t?.()
  }, [flash])
  return flash
}

export function PresentBar({ onJump, count = 0 }: { onJump: () => void; count?: number }) {
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-3 z-raised flex justify-center">
      <Button onClick={onJump} place="pointer-events-auto" variant="filled" raised icon={ArrowDown}>
        {count > 0 ? `${count} new ${count === 1 ? 'message' : 'messages'}` : 'Jump to present'}
      </Button>
    </div>
  )
}
