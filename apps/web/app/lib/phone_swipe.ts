import { backEdgeWidth } from './drawer_drag'
import { HOLD_MS, MOVE_SLOP } from './long_press'
import { mobileOs } from './platform/desktop'

export const iosGestures = () =>
  mobileOs() === 'ios' ||
  /iPhone|iPad|iPod/.test(navigator.userAgent) ||
  (/Macintosh/.test(navigator.userAgent) && navigator.maxTouchPoints > 1)

export const gestureBlocked = () =>
  document.getSelection()?.isCollapsed === false ||
  document.documentElement.hasAttribute('data-dragging')

export function takesOwnGesture(
  target: Element,
  root: HTMLElement,
  scrolled: WeakMap<Element, number>,
  at: number
) {
  if (
    target.closest(
      'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="slider"], [role="separator"], audio, video'
    )
  )
    return true
  for (let el: Element | null = target; el && el !== root; el = el.parentElement) {
    const last = scrolled.get(el)
    if (last !== undefined && at - last < 120) return true
    if (
      el.scrollWidth > el.clientWidth + 1 &&
      /auto|scroll|overlay/.test(getComputedStyle(el).overflowX)
    )
      return true
  }
  return false
}

const BACK_DISTANCE = 64
const backExcluded = [
  'button, a, [role="button"], [role="link"], [role="textbox"], [role="toolbar"]',
  '[data-phone-nav], [data-composer-box], [data-editor], [data-lifted], .touch-none',
  '[data-media-lightbox], [aria-roledescription="carousel"]',
  '[data-call-banner], [data-call-line], [data-call-head], .stage',
].join(', ')

// Watch only the strips the drawers leave free. A browser or OS that takes over the
// gesture cancels it or stops sending cancelable moves. Commit once, on finger lift.
export function watchBackSwipes(begin: () => (() => void) | null) {
  const edge = backEdgeWidth(iosGestures())
  const scrolled = new WeakMap<Element, number>()
  let swipe: {
    start: Touch
    time: number
    direction: number
    claimed: boolean
    back: () => void
  } | null = null

  const reset = () => {
    if (!swipe) return
    swipe = null
    document.removeEventListener('touchmove', move)
  }
  const start = (e: TouchEvent) => {
    reset()
    if (e.touches.length !== 1 || e.defaultPrevented) return
    const touch = e.touches[0]
    const x = touch.clientX
    if (x > edge && window.innerWidth - x > edge) return
    if (
      !(e.target instanceof Element) ||
      e.target.closest(backExcluded) ||
      (window.visualViewport?.scale ?? 1) > 1 ||
      gestureBlocked() ||
      takesOwnGesture(e.target, document.documentElement, scrolled, e.timeStamp)
    )
      return
    const back = begin()
    if (!back) return
    swipe = { start: touch, time: e.timeStamp, direction: x <= edge ? 1 : -1, claimed: false, back }
    document.addEventListener('touchmove', move, { passive: false })
  }
  const move = (e: TouchEvent) => {
    if (!swipe) return
    if (e.touches.length !== 1 || !e.cancelable || e.defaultPrevented) return reset()
    const touch = e.touches[0]
    if (touch.identifier !== swipe.start.identifier) return reset()
    if (!swipe.claimed) {
      const dx = (touch.clientX - swipe.start.clientX) * swipe.direction
      const dy = Math.abs(touch.clientY - swipe.start.clientY)
      if (Math.max(Math.abs(dx), dy) <= MOVE_SLOP) return
      if (dx <= 2 * dy || e.timeStamp - swipe.time >= HOLD_MS || gestureBlocked()) return reset()
      swipe.claimed = true
    }
    e.preventDefault()
  }
  const end = (e: TouchEvent) => {
    const pending = swipe
    reset()
    if (!pending?.claimed || e.touches.length || e.defaultPrevented || gestureBlocked()) return
    const touch = e.changedTouches[0]
    if (!touch || touch.identifier !== pending.start.identifier) return
    const dx = (touch.clientX - pending.start.clientX) * pending.direction
    const dy = Math.abs(touch.clientY - pending.start.clientY)
    if (dx >= BACK_DISTANCE && dx > 2 * dy) pending.back()
  }
  const scroll = (e: Event) => {
    if (e.target instanceof Element) scrolled.set(e.target, e.timeStamp)
  }
  document.addEventListener('scroll', scroll, true)
  document.addEventListener('touchstart', start, { passive: true })
  document.addEventListener('touchend', end, { passive: true })
  document.addEventListener('touchcancel', reset)
  window.addEventListener('popstate', reset)
  window.addEventListener('blur', reset)
  return () => {
    reset()
    document.removeEventListener('scroll', scroll, true)
    document.removeEventListener('touchstart', start)
    document.removeEventListener('touchend', end)
    document.removeEventListener('touchcancel', reset)
    window.removeEventListener('popstate', reset)
    window.removeEventListener('blur', reset)
  }
}
