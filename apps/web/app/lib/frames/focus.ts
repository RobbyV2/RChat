import type { Time } from '../clock'

const yielding = new WeakSet<Element>()

// Mobile sheets put the keyboard away intentionally. A focus guard must leave
// those blurs alone even when the browser reports no next focused element.
export function hostBlur(target: Element | null) {
  if (!(target instanceof HTMLElement)) return
  yielding.add(target)
  try {
    target.blur()
  } finally {
    yielding.delete(target)
  }
}

function textEntry(node: EventTarget | null): HTMLElement | null {
  if (!(node instanceof HTMLElement)) return null
  if (node instanceof HTMLTextAreaElement || node.isContentEditable) return node
  if (
    node instanceof HTMLInputElement &&
    !/^(button|checkbox|color|file|hidden|image|radio|range|reset|submit)$/.test(node.type)
  )
    return node
  return null
}

// One guard per host document. The retained entry is used only for returning
// focus. Its text, label and selection never enter a frame message.
export function frameFocus(doc: Document, clock: Time, ended: AbortSignal) {
  const changes = new Set<() => void>()
  const frames = new Set<HTMLIFrameElement>()
  const options = { capture: true, signal: ended }
  let entry = textEntry(doc.activeElement)
  let clicked: HTMLElement | null = null
  let clickedAt = -Infinity
  let lastMove = -Infinity
  let restoring = false

  function changed() {
    for (const fn of [...changes]) fn()
  }

  function restore(node: HTMLElement | null) {
    if (restoring || !node?.isConnected) return
    restoring = true
    try {
      doc.defaultView?.focus()
      node.focus({ preventScroll: true })
    } finally {
      restoring = false
    }
  }

  function afterBlur() {
    if (ended.aborted || restoring) return
    const active = doc.activeElement
    if (active === doc.body || !active) {
      const now = clock.elapsed()
      if (clicked && now - clickedAt <= 400) restore(clicked)
      else if (now - lastMove <= 300) entry = null
      else restore(entry)
    }
    changed()
  }

  doc.addEventListener(
    'focusin',
    event => {
      if (event.target instanceof HTMLIFrameElement && frames.has(event.target)) return
      entry = textEntry(event.target)
      changed()
    },
    options
  )
  doc.addEventListener(
    'blur',
    event => {
      if (event.target !== entry || !entry) return
      if (yielding.has(entry)) {
        entry = null
        clicked = null
        changed()
      } else {
        // On blur the browser may still report the old active element.
        queueMicrotask(afterBlur)
      }
    },
    options
  )
  doc.addEventListener(
    'pointerdown',
    event => {
      if (!event.isTrusted) return
      lastMove = clock.elapsed()
      clicked = textEntry(event.target)
      if (!clicked) return
      clickedAt = lastMove
      const active = doc.activeElement
      if (active instanceof HTMLIFrameElement && frames.has(active)) {
        active.blur()
        restore(clicked)
      }
    },
    options
  )
  doc.addEventListener(
    'keydown',
    event => {
      if (event.isTrusted && (event.key === 'Tab' || event.key === 'Escape')) {
        clicked = null
        lastMove = clock.elapsed()
      }
    },
    options
  )
  doc.addEventListener('visibilitychange', changed, options)
  ended.addEventListener(
    'abort',
    () => {
      changes.clear()
      frames.clear()
      entry = null
      clicked = null
    },
    { once: true }
  )

  return {
    get textFocused() {
      return !!entry?.isConnected
    },
    observe(frame: HTMLIFrameElement, onChange: () => void) {
      frames.add(frame)
      changes.add(onChange)
      return () => {
        frames.delete(frame)
        changes.delete(onChange)
      }
    },
    enter(frame: HTMLIFrameElement) {
      if (ended.aborted || !frames.has(frame) || frame.inert) return
      entry = null
      clicked = null
      lastMove = clock.elapsed()
      frame.focus({ preventScroll: true })
    },
    leave(frame: HTMLIFrameElement, place: HTMLElement | null) {
      if (doc.activeElement !== frame) return
      frame.blur()
      doc.defaultView?.focus()
      restore(entry?.isConnected ? entry : place)
    },
  }
}

export type FrameFocus = ReturnType<typeof frameFocus>
