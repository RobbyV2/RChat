// The page as the engine sees it, on the real document.
import type { Cancel, Time } from '../clock'
import type { Page, Place, Shot, Spot } from './engine'
import { ONLY, STILL } from './play'
import type { PlaySlot, SlotId } from './slots'
import { spring } from './spring'
import { SPRINGS } from './tokens'

const STYLE = 'data-motion'
const LOOKS = 'data-motion-slots'
// A list is at rest this long (ms) after the last change in it.
const REST_MS = 250
// An exit must never restart a load, reopen a form or keep a secret on screen.
const MAX_COPIED = 1500
const UNCOPIED = [
  'audio', 'video', 'canvas', 'iframe', 'img', 'picture', 'image', 'use', 'object', 'embed',
  'script', 'style', 'link', 'dialog', 'form', 'textarea', 'select', '[contenteditable]',
  'input:not([role="combobox"])', '[type="password"]', '[type="file"]',
  '[src]', '[srcset]', '[style*="url(" i]', '[data-no-copy]', '[data-safety-number]',
  '.streamer-secret',
].join(',')
const PAINT = new Set([
  'class', 'dir', 'style', 'hidden', 'disabled', 'width', 'height', 'viewBox', 'fill',
  'stroke', 'stroke-width', 'stroke-linecap', 'stroke-linejoin', 'd', 'points', 'x', 'y',
  'x1', 'x2', 'y1', 'y2', 'r', 'rx', 'ry', 'cx', 'cy', 'transform', 'opacity',
])
const CARRIED = [
  'color',
  'font',
  'letter-spacing',
  'text-align',
  'direction',
  'white-space',
] as const

interface Taken {
  box: DOMRect
  carried: [string, string][]
  scrolls: [number, number][]
}

const GENTLE = '--motion-spring-gentle'
const BOUNCY = '--motion-spring-bouncy'

const canCopy = (el: Element) =>
  !el.localName.includes('-') &&
  el.getElementsByTagName('*').length <= MAX_COPIED &&
  !el.matches(UNCOPIED) &&
  !el.querySelector(UNCOPIED)

// Keep layout and SVG geometry, never field state, element identities, commands or live regions.
// The copy must not be picked up by a later search, keyboard shortcut or focus trap.
const presentation = (el: Element, doc: Document) => {
  // Children can have changed since the measurement in the previous render.
  if (!canCopy(el)) return null
  const copy = el.cloneNode(true) as HTMLElement
  if (!copy.style) return null
  for (const field of copy.querySelectorAll('input')) {
    const blank = doc.createElement('span')
    blank.className = field.className
    field.replaceWith(blank)
  }
  for (const node of [copy, ...copy.querySelectorAll('*')]) {
    for (const attr of node.getAttributeNames()) if (!PAINT.has(attr)) node.removeAttribute(attr)
  }
  copy.setAttribute('aria-hidden', 'true')
  copy.setAttribute('inert', '')
  copy.setAttribute('data-motion-exit', el.matches('[role="dialog"]') ? 'panel' : '')
  return copy
}

export const page = (doc: Document, time: Time): Page & { close(): void } => {
  const root = doc.documentElement
  const came = new Set<Node>()
  const went = new Set<Node>()
  let clearing: Cancel | undefined
  const note = (records: MutationRecord[]) => {
    for (const r of records) {
      for (const n of r.addedNodes) came.add(n)
      for (const n of r.removedNodes) went.add(n)
    }
    if (clearing || (came.size === 0 && went.size === 0)) return
    clearing = time.after(0, () => {
      clearing = undefined
      came.clear()
      went.clear()
    })
  }
  const watcher = new MutationObserver(note)
  watcher.observe(doc.body, { childList: true, subtree: true })
  const seen = () => note(watcher.takeRecords())

  return {
    hidden: () => doc.visibilityState === 'hidden',
    open(el: Element, slot: PlaySlot) {
      if (el.closest(`[${STILL}]`)) return false
      const only = el.closest(`[${ONLY}]`)
      return !only || only.getAttribute(ONLY) === slot
    },
    within: (el, other) => other !== el && other.contains(el),
    addedWith(el) {
      seen()
      let found: Element | null = null
      for (let n: Node | null = el; n && n !== doc.body; n = n.parentNode)
        if (came.has(n)) found = n as Element
      return found
    },
    removedWith(el) {
      seen()
      let top: Node = el
      while (top.parentNode) top = top.parentNode
      return went.has(top) ? (top as Element) : null
    },
    lastOfOld(added) {
      const before = added.previousElementSibling
      return !added.nextElementSibling && before !== null && !came.has(before)
    },
    place(el): Place {
      const box = el as HTMLElement
      return { x: box.offsetLeft ?? 0, y: box.offsetTop ?? 0 }
    },
    shoot(el): Shot | null {
      if (el.closest('.streamer-mode, [data-no-copy]') || el.matches('input')) return null
      if (!canCopy(el)) return null
      const box = el.getBoundingClientRect()
      if (box.width === 0 || box.height === 0) return null
      if (box.bottom < 0 || box.right < 0) return null
      if (box.top > root.clientHeight || box.left > root.clientWidth) return null
      const style = getComputedStyle(el)
      const inside = el.getElementsByTagName('*')
      const scrolls: [number, number][] = []
      for (let i = 0; i < inside.length; i++) {
        if (inside[i].localName.includes('-')) return null
        if (inside[i].scrollTop > 0) scrolls.push([i, inside[i].scrollTop])
      }
      const taken: Taken = {
        box,
        carried: CARRIED.map(name => [name, style.getPropertyValue(name)]),
        scrolls,
      }
      return taken
    },
    ghost(el, shot) {
      const { box, carried, scrolls } = shot as Taken
      if (doc.body.classList.contains('streamer-mode')) return null
      const copy = presentation(el, doc)
      if (!copy) return null
      const s = copy.style
      for (const [name, value] of carried) s.setProperty(name, value)
      s.setProperty('position', 'fixed')
      s.setProperty('inset', 'auto')
      // The measured viewport position already includes the element's CSS translate.
      s.setProperty('translate', 'none')
      s.setProperty('left', `${box.left}px`)
      s.setProperty('top', `${box.top}px`)
      s.setProperty('width', `${box.width}px`)
      s.setProperty('height', `${box.height}px`)
      s.setProperty('max-width', 'none')
      s.setProperty('max-height', 'none')
      s.setProperty('min-width', '0')
      s.setProperty('min-height', '0')
      s.setProperty('margin', '0')
      s.setProperty('box-sizing', 'border-box')
      s.setProperty('pointer-events', 'none')
      s.setProperty('z-index', 'var(--z-index-drag)')
      doc.body.appendChild(copy)
      const inside = copy.getElementsByTagName('*')
      for (const [i, top] of scrolls) if (inside[i]) inside[i].scrollTop = top
      return copy
    },
    twin(el, inner, ghost) {
      const path: number[] = []
      for (let n = inner; n !== el;) {
        const up = n.parentElement
        if (!up) return null
        path.push(Array.prototype.indexOf.call(up.children, n))
        n = up
      }
      let at: Element | undefined = ghost
      for (let i = path.length - 1; at && i >= 0; i--) at = at.children[path[i]]
      return at ?? null
    },
    drop: ghost => ghost.remove(),
    spots(scope, items) {
      const boxes = new Map<Element, DOMRect>()
      const boxOf = (el: Element) => {
        let box = boxes.get(el)
        if (!box) {
          box = el.getBoundingClientRect()
          boxes.set(el, box)
        }
        return box
      }
      const spots: Spot[] = []
      for (const el of scope.querySelectorAll(items)) {
        const box = boxOf(el)
        const holder = el.parentElement?.closest(items)
        const inside = holder && scope.contains(holder) ? holder : scope
        const base = boxOf(inside)
        const scrolled = inside === scope ? { x: scope.scrollLeft, y: scope.scrollTop } : null
        spots.push({
          el,
          at: {
            x: box.left - base.left + (scrolled?.x ?? 0),
            y: box.top - base.top + (scrolled?.y ?? 0),
          },
          seen:
            box.width > 0 &&
            box.bottom > 0 &&
            box.right > 0 &&
            box.top < root.clientHeight &&
            box.left < root.clientWidth,
        })
      }
      return spots
    },
    watch(scope, items, on) {
      const holds = (n: Node) =>
        n.nodeType === 1 && ((n as Element).matches(items) || !!(n as Element).querySelector(items))
      let resting = time.after(REST_MS, on.rest)
      const lists = new MutationObserver(records => {
        let came = false
        let left = false
        for (const r of records) {
          for (const n of r.addedNodes) came ||= holds(n)
          for (const n of r.removedNodes) left ||= holds(n)
        }
        if (came && left) on.moved()
        resting()
        resting = time.after(REST_MS, on.rest)
      })
      lists.observe(scope, { childList: true, subtree: true })
      return () => {
        lists.disconnect()
        resting()
      }
    },
    mark(style, looks: readonly SlotId[]) {
      if (style === null) {
        root.removeAttribute(STYLE)
        root.removeAttribute(LOOKS)
        root.style.removeProperty(GENTLE)
        root.style.removeProperty(BOUNCY)
        return
      }
      root.setAttribute(STYLE, style)
      if (looks.length) root.setAttribute(LOOKS, looks.join(' '))
      else root.removeAttribute(LOOKS)
      root.style.setProperty(
        GENTLE,
        spring(SPRINGS.gentle.stiffness, SPRINGS.gentle.damping).easing
      )
      root.style.setProperty(
        BOUNCY,
        spring(SPRINGS.bouncy.stiffness, SPRINGS.bouncy.damping).easing
      )
    },
    soon: fn => queueMicrotask(fn),
    close() {
      watcher.disconnect()
      clearing?.()
      came.clear()
      went.clear()
    },
  }
}
