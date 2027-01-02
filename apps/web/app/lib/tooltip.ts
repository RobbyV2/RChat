import { placePopover, type Rect, type Size } from './autocomplete'
import { localRect } from './floating'
import { time } from './platform/time'

export type TipSide = 'top' | 'bottom' | 'left' | 'right'

interface View extends Size {
  left?: number
  top?: number
}

export function placeTooltip(anchor: Rect, size: Size, view: View, preferred: TipSide) {
  const { left = 0, top = 0 } = view
  const rect = localRect(anchor, left, top)
  const position = fitTooltip(rect, size, view, preferred)
  const overlaps =
    position.left < rect.right &&
    position.left + size.width > rect.left &&
    position.top < rect.bottom &&
    position.top + size.height > rect.top
  if (overlaps) {
    // A wide rail label often cannot fit on either horizontal side at high zoom.
    const other = fitTooltip(
      rect,
      size,
      view,
      preferred === 'left' || preferred === 'right' ? 'top' : 'right'
    )
    if (
      other.left >= rect.right ||
      other.left + size.width <= rect.left ||
      other.top >= rect.bottom ||
      other.top + size.height <= rect.top
    )
      return { ...other, left: other.left + left, top: other.top + top }
  }
  return { ...position, left: position.left + left, top: position.top + top }
}

function fitTooltip(anchor: Rect, size: Size, view: Size, preferred: TipSide) {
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

function clipped(text: HTMLElement) {
  if (text.scrollWidth > text.clientWidth) return true
  // A single line can have a pixel of font descent below its box without being ellipsized.
  return getComputedStyle(text).whiteSpace !== 'nowrap' && text.scrollHeight > text.clientHeight + 1
}

function eligible(el: HTMLElement) {
  if (
    !el.isConnected ||
    !el.hasAttribute('data-tooltip') ||
    el.closest('[hidden], [inert], [data-spoiler="hidden"]') ||
    el.getClientRects().length === 0 ||
    getComputedStyle(el).visibility !== 'visible'
  )
    return false
  if (!el.hasAttribute('data-tip-overflow')) return true
  if (clipped(clippedText(el))) return true
  // A fitted display name and its handle shrink independently, or wrap inside a one-line box.
  return (
    el.hasAttribute('data-tip-name') &&
    [...el.querySelectorAll<HTMLElement>('.truncate, .overflow-hidden')].some(clipped)
  )
}

// One set of listeners covers all controls in this document, including disabled buttons and
// controls in native dialogs. Only the candidate under the pointer or keyboard focus is measured.
export function listenForTooltips(doc: Document, present: (anchor: HTMLElement | null) => void) {
  const win = doc.defaultView!
  const fine = win.matchMedia('(any-hover: hover) and (any-pointer: fine)')
  const clock = time()
  let current: HTMLElement | null = null
  let shown = false
  let focused: DOMRect | null = null
  let suppressFocusTip = false
  let hoverDismissed = false
  let dismissedAnchor: WeakSet<HTMLElement> | null = null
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
    resize = change = undefined
    cancelWait = cancelLeave = undefined
    current = null
    focused = null
    if (shown) {
      shown = false
      warmUntil = clock.elapsed() + HANDOFF_MS
      present(null)
    }
  }

  function request(anchor: HTMLElement, keyboard: boolean) {
    cancelLeave?.()
    cancelLeave = undefined
    if (current !== anchor) {
      close()
      current = anchor
    }
    if (keyboard) focused = anchor.getBoundingClientRect()
    if (shown || (!keyboard && cancelWait)) return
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
      change = new MutationObserver(records => {
        if (!eligible(anchor)) return close()
        if (
          records.some(
            record =>
              record.target === anchor &&
              (record.attributeName?.startsWith('data-tip') ||
                record.attributeName === 'data-tooltip' ||
                record.attributeName === 'aria-label')
          )
        )
          present(anchor)
      })
      change.observe(anchor, {
        attributes: true,
        attributeFilter: [
          'data-tooltip',
          'data-tip-side',
          'data-tip-overflow',
          'data-tip-id',
          'data-tip-name',
          'aria-label',
          'hidden',
          'inert',
          'class',
        ],
        childList: true,
        characterData: true,
        subtree: true,
      })
      // Inline anchors don't reliably resize on removal. Watch only the direct path
      // to the document while one card is open, never the entire message subtree.
      for (let parent = anchor.parentElement; parent; parent = parent.parentElement)
        change.observe(parent, {
          childList: true,
          attributes: true,
          attributeFilter: ['hidden', 'inert', 'data-spoiler'],
        })
    }
    cancelWait?.()
    if (keyboard || clock.elapsed() < warmUntil) show()
    else cancelWait = clock.after(HOVER_MS, show)
  }

  const element = (target: EventTarget | null) => (target instanceof Element ? target : null)
  const trigger = (target: EventTarget | null) =>
    element(target)?.closest<HTMLElement>('[data-tooltip]')
  function keyboardTrigger(target: Element) {
    const own = trigger(target)
    if (own || !target.matches('button, a, [role="button"], [role="link"]')) return own
    // Don't make a truncated person's name a second Tab stop in a list row.
    const names = target.querySelectorAll<HTMLElement>('[data-tip-name]')
    return names.length === 1 ? names[0] : undefined
  }
  function leave() {
    if (focused) return
    if (!shown) return close()
    cancelLeave?.()
    cancelLeave = clock.after(CROSS_GAP_MS, close)
  }
  function over(event: PointerEvent) {
    if (event.pointerType === 'touch' || event.buttons) return close()
    if (hoverDismissed || !fine.matches) return
    if (element(event.target)?.closest('[data-tooltip-card]')) {
      cancelLeave?.()
      return
    }
    const el = trigger(event.target)
    if (!el) return leave()
    if (el === trigger(event.relatedTarget)) return
    // An uncut name inside a row should leave the row's own hint available.
    const outer = el.hasAttribute('data-tip-name') && !eligible(el) && trigger(el.parentElement)
    request(outer || el, false)
  }
  function move(event: PointerEvent) {
    if (!hoverDismissed || event.pointerType === 'touch' || event.buttons || !fine.matches) return
    const el = trigger(event.target)
    if (el && dismissedAnchor?.has(el)) return
    hoverDismissed = false
    dismissedAnchor = null
    if (el) request(el, false)
  }
  function out(event: PointerEvent) {
    if (!event.relatedTarget) leave()
  }
  function focus(event: FocusEvent) {
    const target = element(event.target)
    if (suppressFocusTip || !target?.matches(':focus-visible')) return
    const el = keyboardTrigger(target)
    if (el) request(el, true)
  }
  function blur(event: FocusEvent) {
    if (
      current &&
      (focused || current === trigger(event.target)) &&
      current !== trigger(event.relatedTarget)
    )
      close()
  }
  function dismiss() {
    // Removing a popover can send a new pointerover to the trigger beneath a stationary cursor.
    hoverDismissed = true
    if (!current) return
    dismissedAnchor = new WeakSet([current])
    close()
  }
  function down() {
    suppressFocusTip = true
    dismiss()
  }
  function key(event: KeyboardEvent) {
    // Escape can return focus to the opener. Keep its hint closed until keyboard navigation.
    suppressFocusTip = event.key === 'Escape' && !event.isComposing
    if (suppressFocusTip) dismiss()
  }
  function scroll(event: Event) {
    if (shown && element(event.target)?.closest('[data-tooltip-card]')) return
    // Tab can scroll a row into view before focusin and dispatch the scroll afterwards.
    if (
      event.type === 'scroll' &&
      focused &&
      current &&
      (event.target === doc || element(event.target)?.contains(current))
    ) {
      const { left, top } = current.getBoundingClientRect()
      if (left === focused.left && top === focused.top) return
    }
    dismiss()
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
  doc.addEventListener('scroll', scroll, options)
  doc.addEventListener('wheel', scroll, options)
  doc.addEventListener('visibilitychange', dismiss, options)
  doc.addEventListener('fullscreenchange', dismiss, options)
  win.visualViewport?.addEventListener('scroll', dismiss, options)
  win.addEventListener('blur', dismiss, options)
  fine.addEventListener(
    'change',
    () => {
      if (!focused) close()
    },
    options
  )
  return () => {
    events.abort()
    close()
  }
}
