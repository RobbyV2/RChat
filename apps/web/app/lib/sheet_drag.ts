import { layerAbove } from './layer_focus'
import { MOVE_SLOP } from './long_press'
import { gestureBlocked } from './phone_swipe'

interface Point {
  clientX: number
  clientY: number
}

export interface SheetDrag {
  start: Point
  last: Point
  time: number
  claimed: boolean
  distance: number
  speed: number
}

export const startSheetDrag = (point: Point, time: number): SheetDrag => ({
  start: point,
  last: point,
  time,
  claimed: false,
  distance: 0,
  speed: 0,
})

// Give native scrolling and horizontal gestures the whole touch if they win the first move.
// Once the sheet wins, the finger can still reverse direction and put it back.
export function pullSheet(drag: SheetDrag, point: Point, time: number): SheetDrag | null {
  const dy = point.clientY - drag.start.clientY
  if (!drag.claimed) {
    const dx = Math.abs(point.clientX - drag.start.clientX)
    if (Math.max(dx, Math.abs(dy)) <= MOVE_SLOP) return drag
    if (dy <= dx) return null
  }
  const dt = time - drag.time
  return {
    start: drag.start,
    last: point,
    time,
    claimed: true,
    distance: Math.max(0, dy),
    speed: dt > 0 ? (point.clientY - drag.last.clientY) / dt : drag.speed,
  }
}

export function releaseSheet(drag: SheetDrag, height: number, now: number) {
  if (!drag.claimed || height <= 0) return false
  const fling = drag.distance >= 40 && now - drag.time <= 100 && drag.speed >= 0.6
  return fling || drag.distance >= Math.min(96, Math.max(48, height / 4))
}

const controls = [
  'button, a[href], input, select, textarea, label, summary, audio, video, iframe',
  '[contenteditable]:not([contenteditable="false"]), [draggable="true"], [data-long-press]',
  '[role="button"], [role="link"], [role="slider"], [role="textbox"], [role="tab"]',
  '[role^="menuitem"], [role="option"], [role="switch"], [role="radio"], [role="checkbox"]',
  '[tabindex]:not([tabindex="-1"])',
].join(',')

function canPull(target: Element, panel: HTMLElement) {
  if (target.closest('[data-sheet]') !== panel || layerAbove(panel)) return false
  if (target.closest('[data-sheet-grip]')) return true
  if (gestureBlocked() || (window.visualViewport?.scale ?? 1) > 1) return false
  // The list within a sheet and the sheet itself can both be scrollable.
  for (let el: Element | null = target; el; el = el.parentElement) {
    if (el.scrollTop > 0 || el.matches(controls)) return false
    if (el === panel) return true
  }
  return false
}

// React delegates passive touch listeners. Only a downward pull should prevent the browser
// scrolling, so listen directly on the sheet while an eligible touch is in progress.
export function watchSheetDrag(
  panel: HTMLElement,
  paint: (offset: number | null) => void,
  close: () => void
) {
  let drag: SheetDrag | null = null
  let pointer: number | null = null
  const reset = () => {
    if (drag?.claimed) paint(null)
    drag = null
    pointer = null
    panel.removeEventListener('touchmove', move)
  }
  const track = (event: Event, point: Point) => {
    if (!drag || event.defaultPrevented || layerAbove(panel)) return reset()
    drag = pullSheet(drag, point, event.timeStamp)
    if (!drag) return reset()
    if (!drag.claimed) return
    event.preventDefault()
    paint(drag.distance)
  }
  const finish = (event: Event, point?: Point) => {
    if (!drag?.claimed || event.defaultPrevented || layerAbove(panel)) return reset()
    if (point && point.clientY !== drag.last.clientY) drag = pullSheet(drag, point, event.timeStamp)
    const dismiss = drag && releaseSheet(drag, panel.offsetHeight, event.timeStamp)
    if (event.cancelable) event.preventDefault()
    reset()
    if (dismiss) close()
  }
  const move = (event: TouchEvent) => {
    if (event.touches.length !== 1 || !event.cancelable) return reset()
    // A long press can start text selection between touchstart and the first move.
    if (!drag?.claimed && (!(event.target instanceof Element) || !canPull(event.target, panel)))
      return reset()
    track(event, event.touches[0])
  }
  const start = (event: TouchEvent) => {
    reset()
    if (
      event.touches.length !== 1 ||
      event.defaultPrevented ||
      !(event.target instanceof Element) ||
      !canPull(event.target, panel)
    )
      return
    drag = startSheetDrag(event.touches[0], event.timeStamp)
    panel.addEventListener('touchmove', move, { passive: false })
  }
  const end = (event: TouchEvent) => {
    if (event.touches.length) return reset()
    finish(event, event.changedTouches[0])
  }

  // A mouse or pen can pull the handle without interfering with text selection in the body.
  const down = (event: PointerEvent) => {
    if (
      event.pointerType === 'touch' ||
      event.button !== 0 ||
      !event.isPrimary ||
      event.defaultPrevented ||
      !(event.target instanceof Element) ||
      !event.target.closest('[data-sheet-grip]') ||
      !canPull(event.target, panel)
    )
      return
    panel.setPointerCapture(event.pointerId)
    pointer = event.pointerId
    drag = startSheetDrag(event, event.timeStamp)
  }
  const dragPointer = (e: PointerEvent) => {
    if (pointer === e.pointerId) track(e, e)
  }
  const up = (e: PointerEvent) => {
    if (pointer === e.pointerId) finish(e, e)
  }
  const lost = (e: PointerEvent) => {
    if (pointer === e.pointerId) reset()
  }
  panel.addEventListener('touchstart', start, { passive: true })
  panel.addEventListener('touchend', end)
  panel.addEventListener('touchcancel', reset)
  panel.addEventListener('pointerdown', down)
  panel.addEventListener('pointermove', dragPointer)
  panel.addEventListener('pointerup', up)
  panel.addEventListener('pointercancel', lost)
  panel.addEventListener('lostpointercapture', lost)
  window.addEventListener('blur', reset)
  return () => {
    panel.removeEventListener('touchstart', start)
    panel.removeEventListener('touchend', end)
    panel.removeEventListener('touchcancel', reset)
    panel.removeEventListener('pointerdown', down)
    panel.removeEventListener('pointermove', dragPointer)
    panel.removeEventListener('pointerup', up)
    panel.removeEventListener('pointercancel', lost)
    panel.removeEventListener('lostpointercapture', lost)
    window.removeEventListener('blur', reset)
    reset()
  }
}
