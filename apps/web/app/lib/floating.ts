import { placePopover, type Align, type Rect, type Side, type Size } from './autocomplete'
import { originAt } from './motion/origin'

export type { Size } from './autocomplete'

export interface Point {
  x: number
  y: number
}

export const CARD_GAP = 12
export const CARD_MARGIN = 8
export const SHEET_QUERY = '(max-width: 639px)'

const clamp = (value: number, lo: number, hi: number) => Math.max(lo, Math.min(value, hi))

export const placeCard = (
  at: Point,
  card: Size,
  view: Size,
  gap = CARD_GAP,
  margin = CARD_MARGIN
): Point => {
  const right = at.x + gap
  const left = at.x - gap - card.width
  const fitsRight = right + card.width <= view.width - margin
  const x = fitsRight || left < margin ? right : left
  return {
    x: clamp(x, margin, view.width - card.width - margin),
    y: clamp(at.y, margin, view.height - card.height - margin),
  }
}

export interface Area extends Size {
  top: number
  left: number
}

type Viewport = Pick<VisualViewport, 'offsetLeft' | 'offsetTop' | 'width' | 'height'>

// A panel is constrained by both the app (title bar and virtual keyboard) and the
// part of the layout viewport that can actually be seen after pinch zoom and pan.
export function visibleArea(app: Area, view: Viewport | null): Area {
  if (!view) return app
  const top = Math.max(app.top, view.offsetTop)
  const left = Math.max(app.left, view.offsetLeft)
  const bottom = Math.min(app.top + app.height, view.offsetTop + view.height)
  const right = Math.min(app.left + app.width, view.offsetLeft + view.width)
  return { top, left, width: Math.max(0, right - left), height: Math.max(0, bottom - top) }
}

export const localRect = (rect: Rect, left: number, top: number): Rect => ({
  left: rect.left - left,
  right: rect.right - left,
  top: rect.top - top,
  bottom: rect.bottom - top,
})

type Anchor = { point: Point } | { rect: Rect | null; side?: Side; align?: Align }
export interface Placed {
  top: number
  left: number
  transformOrigin: string
}

export function placeAnchored(anchor: Anchor, size: Size, area: Area, rtl = false): Placed {
  let top: number
  let left: number
  let from: Point
  if ('point' in anchor) {
    from = { x: anchor.point.x - area.left, y: anchor.point.y - area.top }
    const pos = placeCard(from, size, area)
    top = pos.y
    left = pos.x
  } else if (anchor.rect) {
    const rect = localRect(anchor.rect, area.left, area.top)
    const edge = anchor.align ?? 'start'
    const align = !rtl || edge === 'center' ? edge : edge === 'end' ? 'start' : 'end'
    const pos = placePopover(rect, size, area, anchor.side ?? 'bottom', align)
    top = pos.top
    left = pos.left
    from = { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 }
  } else {
    from = { x: area.width / 2, y: area.height / 2 }
    top = from.y - size.height / 2
    left = from.x - size.width / 2
  }
  return {
    top: top + area.top,
    left: left + area.left,
    transformOrigin: originAt(from, { left, top, ...size }),
  }
}

// Both anchored dialogs and menus live on an Overlay. Size before positioning so
// wrapping at a new width is accounted for in that same layout pass.
export function watchFloating(
  panel: HTMLElement,
  anchor: HTMLElement | null,
  place: (size: Size, area: Area, rtl: boolean, app: Area) => void
) {
  const parent = panel.parentElement
  const win = panel.ownerDocument.defaultView
  if (!parent || !win) return
  const view = win.visualViewport
  const position = () => {
    if (!panel.isConnected) return
    const app = parent.getBoundingClientRect()
    const area = visibleArea(app, view)
    panel.style.setProperty('--app-layer-width', area.width + 'px')
    panel.style.setProperty('--app-layer-height', area.height + 'px')
    const size = { width: panel.offsetWidth, height: panel.offsetHeight }
    place(size, area, getComputedStyle(panel).direction === 'rtl', app)
  }
  const scroll = (event: Event) => {
    if (!(event.target instanceof Node && panel.contains(event.target))) position()
  }
  position()
  const resize = new ResizeObserver(position)
  resize.observe(panel)
  resize.observe(parent)
  if (anchor) {
    resize.observe(anchor)
    const group = anchor.closest('[data-menu-level]')
    if (group) resize.observe(group)
    win.addEventListener('scroll', scroll, true)
  }
  win.addEventListener('resize', position)
  view?.addEventListener('resize', position)
  view?.addEventListener('scroll', position)
  return () => {
    resize.disconnect()
    win.removeEventListener('scroll', scroll, true)
    win.removeEventListener('resize', position)
    view?.removeEventListener('resize', position)
    view?.removeEventListener('scroll', position)
    panel.style.removeProperty('--app-layer-width')
    panel.style.removeProperty('--app-layer-height')
  }
}
