'use client'

import { hostBlur } from '../lib/frames/focus'
import { COARSE_QUERY, useMedia } from '../lib/use_media'
import { createPortal } from 'react-dom'
import type { Cancel } from '../lib/clock'
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react'
import type {
  ReactNode,
  DragEvent as ReactDragEvent,
  MouseEvent as ReactMouseEvent,
  PointerEvent as ReactPointerEvent,
  TouchEvent as ReactTouchEvent,
} from 'react'
import { Check, ChevronLeft, ChevronRight } from 'lucide-react'
import { client } from '../lib/client/client'
import { ctxFor } from '../lib/actions/ctx'
import { REVEAL_ACTION } from '../lib/actions/masked'
import { isActionMenu, itemFor } from '../lib/actions/menu'
import { useStore, type ContextMenuItem, type ContextMenuState } from '../lib/store'
import {
  HOLD_MS,
  PRESSED_DELAY_MS,
  idlePress,
  pressStep,
  swallowsClick,
  type PressInput,
} from '../lib/long_press'
import { EDITABLE } from '../lib/follow'
import { withActionElement } from '../lib/masked_reveal'
import { dnd, type DragSpec } from './drag'
import { IconButton, ListRow } from './controls'
import { Inset, Row, Stack, Surface } from './layout'
import { Overlay, Sheet } from './ui'
import { time } from '../lib/platform/time'
import { plays } from '../lib/motion/play'
import { choiceIndex } from '../lib/choice_keys'
import { layerAbove } from '../lib/layer_focus'
import { tabStops } from '../lib/focusable'
import { watchFloating, type Point } from '../lib/floating'
import { menuMatch, placeMenu, type MenuTyping } from '../lib/menu_navigation'
import { useLayerFocus } from './layer_focus'

let press = idlePress
let owner: HTMLElement | null = null
let opener: ((x: number, y: number) => void) | null = null
let dragSpec: DragSpec | null = null
let pointerId: number | null = null
let touchId: number | null = null
const claimed = new WeakSet<Event>()
let holdTimer: Cancel | null = null
let pressedTimer: Cancel | null = null
const guarded = new WeakSet<Window>()

const onScroll = () => void drive({ kind: 'cancel', now: time().now() })

// Opens a row's menu for `el`. A menu built by hand gets the registry's Show masked text row
// too; action menus list it themselves.
const openFor = (el: Element | null, open: () => void) =>
  withActionElement(el, () => {
    const before = client.overlayOwner()?.store.getState().contextMenu
    open()
    const acct = client.overlayOwner()
    const menu = acct?.store.getState().contextMenu
    if (!acct || !menu || menu === before || isActionMenu(menu)) return
    const row = itemFor(
      REVEAL_ACTION,
      ctxFor(acct.store.getState(), { kind: 'none' }, 'menu', acct)
    )
    if (row) acct.store.setState({ contextMenu: { ...menu, items: [...menu.items, row] } })
  })

const clearPress = () => {
  holdTimer?.()
  pressedTimer?.()
  holdTimer = null
  pressedTimer = null
  owner?.removeAttribute('data-pressed')
  document.removeEventListener('scroll', onScroll, true)
}

const armPress = () => {
  holdTimer = time().after(HOLD_MS, () => {
    holdTimer = null
    drive(owner?.isConnected ? { kind: 'timer' } : { kind: 'cancel', now: time().now() })
  })
  pressedTimer = time().after(PRESSED_DELAY_MS, () => {
    pressedTimer = null
    if (owner?.isConnected) owner.setAttribute('data-pressed', '')
  })
  document.addEventListener('scroll', onScroll, { capture: true, passive: true })
}

const abortDrag = () => void drive({ kind: 'escape' })

const drive = (input: PressInput, open = opener, from = owner) => {
  const prev = press
  const [next, out] = pressStep(press, input)
  press = next
  if (out.clear) clearPress()
  if (out.arm) armPress()
  if (next.phase === 'idle') touchId = null
  if (next.phase === 'idle' || next.phase === 'held') {
    owner = null
    opener = null
    dragSpec = null
  }
  if (prev.phase === 'lifted' && next.phase !== 'lifted') dnd.unlift()
  if (out.lift && owner) {
    navigator.vibrate?.(10)
    dnd.lift(owner)
  }
  if (out.drag === 'start' && input.kind === 'move' && owner && dragSpec) {
    if (next.mouse && pointerId !== null) owner.setPointerCapture?.(pointerId)
    dnd.start(dragSpec, owner, prev.x, prev.y, abortDrag)
    dnd.move(input.x, input.y)
  }
  if (out.drag === 'drop' || out.drag === 'cancel') dnd.finish(out.drag === 'drop')
  if (out.open && open && (input.kind === 'native' || from?.isConnected)) {
    if (press.phase === 'held') navigator.vibrate?.(10)
    const at = out.open
    openFor(from, () => open(at.x, at.y))
  }
  return out
}

const onMouseMove = (e: PointerEvent) => {
  if (e.pointerId !== pointerId) return
  if (press.phase === 'dragging') dnd.move(e.clientX, e.clientY)
  else drive({ kind: 'move', x: e.clientX, y: e.clientY })
}

const onMouseUp = (e: PointerEvent) => {
  if (e.pointerId !== pointerId) return
  if (press.phase === 'dragging') dnd.move(e.clientX, e.clientY)
  unwatchMouse()
  drive({ kind: e.type === 'pointerup' ? 'end' : 'cancel', now: time().now() })
}

const watchMouse = () => {
  window.addEventListener('pointermove', onMouseMove)
  window.addEventListener('pointerup', onMouseUp)
  window.addEventListener('pointercancel', onMouseUp)
}

const unwatchMouse = () => {
  if (pointerId === null) return
  window.removeEventListener('pointermove', onMouseMove)
  window.removeEventListener('pointerup', onMouseUp)
  window.removeEventListener('pointercancel', onMouseUp)
  pointerId = null
}

const guardClicks = () => {
  if (guarded.has(window)) return
  guarded.add(window)
  window.addEventListener(
    'click',
    e => {
      if (!swallowsClick(press, time().now())) return
      e.preventDefault()
      e.stopPropagation()
    },
    true
  )
  window.addEventListener(
    'touchstart',
    e => {
      if (e.touches.length === 1) unwatchMouse()
      drive({ kind: 'touch', touches: e.touches.length })
    },
    { capture: true, passive: true }
  )
  window.addEventListener(
    'pointerdown',
    e => {
      if (e.pointerType === 'touch') return
      unwatchMouse()
      drive({ kind: 'touch', touches: 1 })
    },
    { capture: true, passive: true }
  )
  window.addEventListener(
    'keydown',
    () => {
      if (pointerId === null && (press.phase === 'held' || press.guardUntil)) drive({ kind: 'key' })
    },
    { capture: true, passive: true }
  )
  window.addEventListener('blur', () => {
    unwatchMouse()
    drive({ kind: 'cancel', now: time().now() })
  })
}

const primary = (list: ReactTouchEvent['touches']) => {
  if (touchId === null) return
  for (let i = 0; i < list.length; i++) if (list[i].identifier === touchId) return list[i]
}

const claim = (e: { nativeEvent: Event }) => {
  if (claimed.has(e.nativeEvent)) return false
  claimed.add(e.nativeEvent)
  return true
}

interface LongPressProps {
  'data-long-press': ''
  'data-drag-key'?: string
  onTouchStart: (e: ReactTouchEvent<HTMLElement>) => void
  onTouchMove: (e: ReactTouchEvent<HTMLElement>) => void
  onTouchEnd: (e: ReactTouchEvent<HTMLElement>) => void
  onTouchCancel: (e: ReactTouchEvent<HTMLElement>) => void
  onContextMenu: (e: ReactMouseEvent<HTMLElement>) => void
  onPointerDown?: (e: ReactPointerEvent<HTMLElement>) => void
  onDragStart?: (e: ReactDragEvent<HTMLElement>) => void
}

export function longPress(open: (x: number, y: number) => void, drag?: DragSpec): LongPressProps {
  const props: LongPressProps = {
    'data-long-press': '',
    onTouchStart: e => {
      if (!claim(e)) return
      guardClicks()
      const t = e.touches[0]
      if (e.touches.length === 1) {
        clearPress()
        owner = e.currentTarget
        opener = open
        dragSpec = drag ?? null
        touchId = t.identifier
      }
      drive({
        kind: 'start',
        x: t.clientX,
        y: t.clientY,
        touches: e.touches.length,
        drag: drag !== undefined,
      })
    },
    onTouchMove: e => {
      if (!claim(e)) return
      const t = primary(e.touches)
      if (!t) return
      if (press.phase === 'dragging') dnd.move(t.clientX, t.clientY)
      else drive({ kind: 'move', x: t.clientX, y: t.clientY })
    },
    onTouchEnd: e => {
      if (!claim(e)) return
      const t = primary(e.changedTouches)
      if (!t) return
      if (press.phase === 'dragging') dnd.move(t.clientX, t.clientY)
      if (drive({ kind: 'end', now: time().now() }).swallow && e.cancelable) e.preventDefault()
    },
    onTouchCancel: e => {
      if (!claim(e) || !primary(e.changedTouches)) return
      drive({ kind: 'cancel', now: time().now() })
    },
    onContextMenu: e => {
      if (!claim(e)) return
      e.preventDefault()
      let { clientX: x, clientY: y } = e
      // Some browsers send a menu key or Shift+F10 at the window origin.
      if (x === 0 && y === 0 && e.button === 0) {
        const rect = e.currentTarget.getBoundingClientRect()
        x = getComputedStyle(e.currentTarget).direction === 'rtl' ? rect.right : rect.left
        y = rect.bottom
      }
      drive({ kind: 'native', x, y, now: time().now() }, open, e.currentTarget)
    },
  }
  if (!drag) return props
  return {
    ...props,
    'data-drag-key': drag.key,
    onPointerDown: e => {
      if (e.pointerType === 'touch' || e.button !== 0 || !claim(e)) return
      guardClicks()
      clearPress()
      owner = e.currentTarget
      opener = open
      dragSpec = drag
      pointerId = e.pointerId
      drive({ kind: 'mouse', x: e.clientX, y: e.clientY })
      watchMouse()
    },
    onDragStart: e => e.preventDefault(),
  }
}

export { COARSE_QUERY, useMedia }

const useCoarse = () => useMedia(COARSE_QUERY)

type MenuItem = ContextMenuItem

// A pointer can hover into a flyout. On touch, show one level with a Back row.
interface Level {
  items: MenuItem[]
  label: string
  from: number
}

const menuIds = new WeakMap<object, number>()
let menuSeq = 0
const menuId = (menu: object) => {
  let id = menuIds.get(menu)
  if (id === undefined) {
    menuSeq += 1
    id = menuSeq
    menuIds.set(menu, id)
  }
  return id
}

const itemsOf = (root: HTMLElement | null, level: number) =>
  Array.from(root?.querySelectorAll<HTMLElement>(`[data-menu-item][data-level="${level}"]`) ?? [])

const roleOf = (it: MenuItem) =>
  it.checked === undefined ? 'menuitem' : it.radio ? 'menuitemradio' : 'menuitemcheckbox'

function Indicator({ it, size }: { it: MenuItem; size: number }) {
  if (it.submenu?.length)
    return (
      <ChevronRight
        size={size}
        aria-hidden
        className="shrink-0 text-on-surface-variant rtl:rotate-180"
      />
    )
  if (it.checked !== undefined && it.radio)
    return (
      <span
        aria-hidden
        className={`flex shrink-0 items-center justify-center rounded-full border-2 ${
          it.checked ? 'border-primary' : 'border-on-surface-variant'
        }`}
        style={{ width: size, height: size }}
      >
        {it.checked && <span className="size-2 rounded-full bg-primary" />}
      </span>
    )
  if (it.checked !== undefined)
    return (
      <span
        aria-hidden
        className={`flex shrink-0 items-center justify-center rounded-sm border-2 ${
          it.checked ? 'border-primary bg-primary text-on-primary' : 'border-on-surface-variant'
        }`}
        style={{ width: size, height: size }}
      >
        {it.checked && <Check size={size - 6} strokeWidth={3} />}
      </span>
    )
  return null
}

function MenuRow({
  rowId,
  it,
  level,
  index,
  open,
  coarse,
  leading,
  controls,
  onEnter,
  onPick,
}: {
  rowId: string
  it: MenuItem
  level: number
  index: number
  open: boolean
  coarse: boolean
  // Reserve a single column for icons and swatches if any row needs it.
  leading: boolean
  controls?: string
  onEnter?: (el: HTMLElement) => void
  onPick: (keyboard: boolean) => void
}) {
  const size = coarse ? 20 : 16
  const id = useId()
  const hasSub = !!it.submenu?.length
  const hint = !coarse && it.hint
  return (
    <ListRow
      id={rowId}
      role={roleOf(it)}
      aria-checked={it.checked}
      aria-haspopup={hasSub ? 'menu' : undefined}
      aria-expanded={hasSub ? open : undefined}
      aria-controls={open ? controls : undefined}
      aria-describedby={hint ? id : undefined}
      tabIndex={index === 0 ? 0 : -1}
      aria-disabled={it.disabled || undefined}
      data-menu-item=""
      data-menu-index={index}
      onPointerEnter={
        onEnter
          ? e => {
              if (e.pointerType !== 'touch') onEnter(e.currentTarget)
            }
          : undefined
      }
      onClick={e => onPick(e.detail === 0)}
      data-level={level}
      variant={coarse ? 'menu-touch' : 'menu'}
      wrap
      tone={it.danger ? 'danger' : 'plain'}
      leading={
        it.swatch ? (
          <span
            aria-hidden
            data-swatch={it.swatch}
            style={{ backgroundColor: it.swatch, width: size, height: size }}
            className="shrink-0 rounded-full edge-outline-variant"
          />
        ) : it.icon ? (
          <it.icon size={size} aria-hidden className="shrink-0" />
        ) : (
          leading && <span aria-hidden className="shrink-0" style={{ width: size }} />
        )
      }
      label={it.label}
      description={
        it.subtitle && (
          <span
            className={`block ${coarse ? 'text-sm text-pretty' : it.wrap ? 'max-w-64 text-pretty' : 'truncate'}`}
          >
            {it.subtitle}
          </span>
        )
      }
      trailing={
        <>
          {hint && (
            <kbd
              id={id}
              aria-hidden
              data-key-hint=""
              className="max-w-1/3 truncate font-mono text-xs text-on-surface-variant"
            >
              {hint}
            </kbd>
          )}
          <Indicator it={it} size={size} />
        </>
      }
    />
  )
}

function Panel({
  id,
  label = 'Actions',
  labelledBy,
  place,
  level,
  header,
  children,
  onEnter,
  onScroll,
}: {
  id: string
  label?: string
  labelledBy?: string
  place: Point
  level: number
  header?: ReactNode
  children: ReactNode
  onEnter: () => void
  onScroll: () => void
}) {
  const ref = useRef<HTMLDivElement>(null)
  // Placement is relative to the usable app area. A late header or font load can
  // change both size and the side of a flyout after the first paint.
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    const anchor = labelledBy ? el.ownerDocument.getElementById(labelledBy) : null
    return watchFloating(el, anchor, (size, area, rtl, app) => {
      const from = anchor?.isConnected ? { beside: anchor.getBoundingClientRect() } : place
      const pos = placeMenu(from, size, area, rtl)
      el.style.left = pos.left + area.left - app.left + 'px'
      el.style.top = pos.top + area.top - app.top + 'px'
      el.style.transformOrigin = pos.transformOrigin
    })
  }, [place, labelledBy])

  return (
    <div
      ref={plays('menu', ref)}
      role="menu"
      id={id}
      aria-label={labelledBy ? undefined : label}
      aria-labelledby={labelledBy}
      data-menu-level={level}
      className="app-menu absolute w-max overflow-y-auto overscroll-contain rounded-xl bg-surface-container-high text-on-surface shadow-elevation-2 edge-outline-variant"
      onPointerEnter={onEnter}
      onScroll={onScroll}
    >
      <Inset pad="xs">
        {header && (
          <Surface pad="sm" inset="bar" tone="plain" radius="none" border="bottom">
            {header}
          </Surface>
        )}
        <Stack gap="none">{children}</Stack>
      </Inset>
    </div>
  )
}

function OpenMenu({ menu, coarse }: { menu: ContextMenuState; coarse: boolean }) {
  const close = useStore(s => s.closeContextMenu)
  const narrow = useMedia('(width < 48rem)')
  const ref = useRef<HTMLDivElement>(null)
  const [stack, setStack] = useState<Level[]>([])
  const id = useId()
  const typing = useRef<MenuTyping | null>(null)
  const hover = useRef<Cancel | null>(null)
  const focusNext = useRef<{ level: number; index: number } | null>({ level: 0, index: 0 })
  const root = useMemo(() => ({ x: menu.x, y: menu.y }), [menu.x, menu.y])

  const levels: MenuItem[][] = [menu.items, ...stack.map(l => l.items)]
  const cancelHover = () => {
    hover.current?.()
    hover.current = null
  }
  useLayoutEffect(() => () => cancelHover(), [])
  useLayerFocus(ref, { takeFocus: false, trap: false, avoidEditor: true })

  const openSub = (level: number, index: number, focus: boolean) => {
    const it = levels[level]?.[index]
    if (!it?.submenu?.length || it.disabled) return
    const sub = it.submenu
    typing.current = null
    if (focus) focusNext.current = { level: level + 1, index: 0 }
    setStack(st => {
      const cur = st[level]
      if (cur && cur.from === index && cur.items === sub && !focus) return st
      return [...st.slice(0, level), { items: sub, label: it.label, from: index }]
    })
  }

  const back = () => {
    const top = stack[stack.length - 1]
    if (!top) return
    cancelHover()
    typing.current = null
    focusNext.current = { level: stack.length - 1, index: top.from }
    setStack(stack.slice(0, -1))
  }

  useLayoutEffect(() => {
    const want = focusNext.current
    if (!want) return
    focusNext.current = null
    itemsOf(ref.current, want.level)[want.index]?.focus()
  })

  // Keep header controls reachable. Tab at the edge dismisses the menu and returns
  // to the opener; arrows and type-ahead move through actions without running them.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const panel = ref.current
      if (!panel || layerAbove(panel) || e.defaultPrevented || e.isComposing) return
      const key = e.key
      if (
        key !== 'Escape' &&
        key !== 'Tab' &&
        e.target instanceof Element &&
        e.target.closest(EDITABLE)
      )
        return
      if (e.altKey || e.metaKey || e.ctrlKey) return
      const active = document.activeElement
      const depth = stack.length
      const owner = active?.closest<HTMLElement>('[data-menu-level]')
      const level =
        coarse || !owner || !panel.contains(owner) ? depth : Number(owner.dataset.menuLevel)
      const rows = itemsOf(panel, level)
      const current = rows.findIndex(row => row === active)
      const take = () => {
        e.preventDefault()
        e.stopPropagation()
        cancelHover()
        typing.current = null
      }
      if (key === 'Escape') {
        take()
        if (depth > 0) back()
        else close()
        return
      }
      if (key === 'Tab') {
        take()
        const stops = tabStops(panel)
        const from = stops.findIndex(row => row === (current >= 0 ? rows[0] : active))
        const to = from + (e.shiftKey ? -1 : 1)
        if (from >= 0 && stops[to]) stops[to].focus()
        else close()
        return
      }
      const rtl = getComputedStyle(panel).direction === 'rtl'
      if (key === (rtl ? 'ArrowRight' : 'ArrowLeft')) {
        take()
        if (depth > 0) back()
        return
      }
      if (key === (rtl ? 'ArrowLeft' : 'ArrowRight')) {
        take()
        if (current >= 0) openSub(level, current, true)
        return
      }
      if (!rows.length || !levels[level]) return
      const move = choiceIndex(key, current, rows.length, 'vertical')
      const match =
        move === null
          ? menuMatch(levels[level], current, key, time().elapsed(), typing.current)
          : null
      const next = move ?? match?.index
      if (next === undefined) return
      take()
      if (match) typing.current = match.typing
      if (next < 0) return
      rows[next]?.focus()
      if (!coarse && depth > level) setStack(st => st.slice(0, level))
    }
    window.addEventListener('keydown', onKey, true)
    window.addEventListener('blur', close)
    if (!coarse) window.addEventListener('resize', close)
    return () => {
      window.removeEventListener('keydown', onKey, true)
      window.removeEventListener('blur', close)
      window.removeEventListener('resize', close)
    }
  })

  // Enter or Space moves focus into the submenu. Touch always does this, because the parent
  // row is gone.
  const pick = (level: number, index: number, keyboard: boolean) => {
    const it = levels[level]?.[index]
    cancelHover()
    if (!it || it.disabled) return
    if (it.submenu?.length) {
      openSub(level, index, keyboard || coarse)
      return
    }
    close()
    it.action?.()
  }

  const trim = (level: number) => {
    cancelHover()
    if (stack.length > level) setStack(st => st.slice(0, level))
  }

  const rowsOf = (items: MenuItem[], level: number) => {
    const leading = items.some(item => item.icon || item.swatch)
    return items.map((it, index) => (
      <MenuRow
        key={`${level}:${index}`}
        rowId={`${id}-${level}-item-${index}`}
        it={it}
        level={level}
        index={index}
        open={!coarse && stack[level]?.from === index}
        controls={`${id}-${level + 1}`}
        coarse={coarse}
        leading={leading}
        onEnter={
          coarse
            ? undefined
            : el => {
                cancelHover()
                if (stack[level]?.from === index) return
                const show = () => {
                  if (!el.isConnected) return
                  if (!it.disabled && it.submenu?.length) openSub(level, index, false)
                  else trim(level)
                }
                // Crossing a neighboring row on the way into the open flyout should not
                // make it disappear. The first submenu and all clicks still open at once.
                if (stack.length > level) hover.current = time().after(140, show)
                else show()
              }
        }
        onPick={keyboard => pick(level, index, keyboard)}
      />
    ))
  }

  const depth = stack.length
  const top = stack[depth - 1]
  const touchHeader = top ? (
    <Row gap="2xs">
      <IconButton icon={ChevronLeft} label="Back" size="lg" onClick={back} />
      <span id={id} className="min-w-0 truncate text-base font-medium text-on-surface">
        {top.label}
      </span>
    </Row>
  ) : (
    menu.header
  )

  if (coarse && narrow) {
    return (
      <Sheet
        role="menu"
        scroll
        selectable={false}
        overlay={{
          onContextMenu: e => {
            e.preventDefault()
            if (press.phase !== 'held') close()
          },
        }}
        onClose={close}
        ref={ref}
        data-menu-level={depth}
        aria-label={top ? undefined : 'Actions'}
        aria-labelledby={top ? id : undefined}
        onClick={e => e.stopPropagation()}
        onContextMenu={e => {
          e.preventDefault()
          e.stopPropagation()
        }}
      >
        {touchHeader && (
          <Surface pad={top ? 'sm' : 'lg'} inset="bar" tone="plain" radius="none" border="bottom">
            {touchHeader}
          </Surface>
        )}
        {rowsOf(levels[depth], depth)}
      </Sheet>
    )
  }

  return (
    <Overlay
      backdrop="clear"
      ref={ref}
      onClose={close}
      onContextMenu={e => {
        if (e.defaultPrevented) return
        e.preventDefault()
        if (!coarse || press.phase !== 'held') close()
      }}
    >
      {/* A tablet with the sidebar open needs the menu by its trigger, inside
          the visible viewport. Keep the larger targets and one level at a time. */}
      {coarse ? (
        <Panel
          key={depth}
          id={`${id}-${depth}`}
          label={top?.label}
          level={depth}
          place={root}
          header={touchHeader}
          onEnter={cancelHover}
          onScroll={cancelHover}
        >
          {rowsOf(levels[depth], depth)}
        </Panel>
      ) : (
        levels.map((items, level) => (
          <Panel
            key={level === 0 ? 'root' : `${level}:${stack[level - 1]?.from}`}
            id={`${id}-${level}`}
            labelledBy={
              level === 0 ? undefined : `${id}-${level - 1}-item-${stack[level - 1].from}`
            }
            level={level}
            place={root}
            header={level === 0 ? menu.header : undefined}
            onEnter={cancelHover}
            onScroll={() => trim(level)}
          >
            {rowsOf(items, level)}
          </Panel>
        ))
      )}
    </Overlay>
  )
}

export function ContextMenu() {
  const menu = useStore(s => s.contextMenu)
  const coarse = useCoarse()

  useLayoutEffect(() => {
    if (!menu || !coarse) return
    const active = document.activeElement
    if (active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement)
      hostBlur(active)
  }, [menu, coarse])

  if (!menu) return null
  const panel = <OpenMenu key={menuId(menu)} menu={menu} coarse={coarse} />
  // An anchored profile or picker may already be mounted under the body.
  return typeof document === 'undefined' ? panel : createPortal(panel, document.body)
}
