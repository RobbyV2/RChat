import { placePopover, type Rect, type Size } from './autocomplete'
import { time } from './platform/time'

export type TipSide = 'top' | 'bottom' | 'left' | 'right'

export function placeTooltip(anchor: Rect, size: Size, view: Size, preferred: TipSide) {
  const across = preferred === 'left' || preferred === 'right'
  const bounds = across
    ? { top: anchor.left, bottom: anchor.right, left: anchor.top, right: anchor.bottom }
    : anchor
  const swap = (box: Size) => (across ? { width: box.height, height: box.width } : box)
  const box = swap(size)
  const side = preferred === 'right' || preferred === 'bottom' ? 'bottom' : 'top'
  const position = placePopover(bounds, box, swap(view), side, 'center')
  const after = position.top + box.height / 2 > (bounds.top + bounds.bottom) / 2
  const center = (bounds.left + bounds.right) / 2 - position.left
  const inset = Math.min(12, box.width / 2)
  return {
    left: across ? position.top : position.left,
    top: across ? position.left : position.top,
    side: across ? (after ? 'right' : 'left') : after ? 'bottom' : 'top',
    arrow: Math.max(inset, Math.min(center, box.width - inset)),
  }
}

const HOVER_MS = 400
const HANDOFF_MS = 300
const CROSS_GAP_MS = 100

function clippedText(el: HTMLElement) {
  return el.querySelector<HTMLElement>('[data-tip-text]') ?? el
}

function eligible(el: HTMLElement) {
  if (!el.isConnected || el.getClientRects().length === 0) return false
  if (!el.hasAttribute('data-tip-overflow')) return true
  const text = clippedText(el)
  if (text.scrollWidth > text.clientWidth) return true
  // A single line can have a pixel of font descent below its box without being ellipsized.
  return getComputedStyle(text).whiteSpace !== 'nowrap' && text.scrollHeight > text.clientHeight + 1
}

// One set of listeners covers all controls in this document, including disabled buttons and
// controls in native dialogs. Only the candidate under the pointer or keyboard focus is measured.
export function listenForTooltips(doc: Document, present: (anchor: HTMLElement | null) => void) {
  const win = doc.defaultView!
  const fine = win.matchMedia('(any-hover: hover) and (any-pointer: fine)')
  const clock = time()
  let current: HTMLElement | null = null
  let shown = false
  let focused = false
  let pointerFocus = false
  let hoverDismissed = false
  let dismissedAnchor: HTMLElement | null = null
  let warmUntil = -Infinity
  let cancelWait: (() => void) | undefined
  let cancelLeave: (() => void) | undefined
  let resize: ResizeObserver | undefined
  let change: MutationObserver | undefined

  function close() {
    cancelWait?.()
    cancelLeave?.()
    resize?.disconnect()
    change?.disconnect()
    cancelWait = cancelLeave = undefined
    current = null
    focused = false
    if (shown) {
      shown = false
      warmUntil = clock.elapsed() + HANDOFF_MS
      present(null)
    }
  }

  function request(anchor: HTMLElement, keyboard: boolean) {
    cancelLeave?.()
    cancelLeave = undefined
    if (!fine.matches || !eligible(anchor)) return close()
    if (current !== anchor) {
      close()
      current = anchor
    } else if (shown || (!keyboard && cancelWait)) {
      return
    }
    focused = keyboard
    const show = () => {
      cancelWait = undefined
      if (current !== anchor || !eligible(anchor)) return close()
      shown = true
      present(anchor)
      resize = new ResizeObserver(() => {
        if (!eligible(anchor)) close()
      })
      resize.observe(anchor)
      if (anchor.hasAttribute('data-tip-overflow')) resize.observe(clippedText(anchor))
      change = new MutationObserver(() => {
        if (eligible(anchor) && anchor.hasAttribute('data-tooltip')) present(anchor)
        else close()
      })
      change.observe(anchor, {
        attributes: true,
        attributeFilter: ['data-tooltip', 'data-tip-side', 'data-tip-overflow', 'data-tip-id'],
      })
    }
    cancelWait?.()
    if (keyboard || clock.elapsed() < warmUntil) show()
    else cancelWait = clock.after(HOVER_MS, show)
  }

  const element = (target: EventTarget | null) => (target instanceof Element ? target : null)
  const trigger = (target: EventTarget | null) =>
    element(target)?.closest<HTMLElement>('[data-tooltip]')
  function leave() {
    if (focused) return
    if (!shown) return close()
    cancelLeave?.()
    cancelLeave = clock.after(CROSS_GAP_MS, close)
  }
  function over(event: PointerEvent) {
    if (event.pointerType === 'touch') return close()
    if (hoverDismissed) return
    if (element(event.target)?.closest('[data-tooltip-card]')) {
      cancelLeave?.()
      return
    }
    const el = trigger(event.target)
    if (el && el !== trigger(event.relatedTarget)) request(el, false)
    else if (!el) leave()
  }
  function move(event: PointerEvent) {
    if (!hoverDismissed || event.pointerType === 'touch') return
    const el = trigger(event.target)
    if (el && el === dismissedAnchor) return
    hoverDismissed = false
    dismissedAnchor = null
    if (el) request(el, false)
  }
  function out(event: PointerEvent) {
    if (!event.relatedTarget) leave()
  }
  function focus(event: FocusEvent) {
    const el = trigger(event.target)
    if (el && !pointerFocus && element(event.target)?.matches(':focus-visible')) request(el, true)
  }
  function blur(event: FocusEvent) {
    if (current && current === trigger(event.target) && current !== trigger(event.relatedTarget))
      close()
  }
  function dismiss() {
    // Removing a popover can send a new pointerover to the trigger beneath a stationary cursor.
    hoverDismissed = true
    if (current) dismissedAnchor = current
    close()
  }
  function down() {
    pointerFocus = true
    dismiss()
  }
  function key(event: KeyboardEvent) {
    pointerFocus = false
    if (event.key === 'Escape') dismiss()
  }
  const events = new AbortController()
  const options = { capture: true, passive: true, signal: events.signal }
  doc.addEventListener('pointerover', over, options)
  doc.addEventListener('pointerout', out, options)
  doc.addEventListener('pointermove', move, options)
  doc.addEventListener('pointerdown', down, options)
  doc.addEventListener('focusin', focus, options)
  doc.addEventListener('focusout', blur, options)
  doc.addEventListener('keydown', key, options)
  doc.addEventListener('scroll', dismiss, options)
  doc.addEventListener('wheel', dismiss, options)
  win.addEventListener('blur', dismiss, options)
  fine.addEventListener('change', close, options)
  return () => {
    events.abort()
    close()
  }
}
