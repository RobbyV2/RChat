import { tabStops, visibleControl } from './focusable'

// The active layer owns its keys, including when a nested dialog lives inside its parent's
// DOM tree. Record mount order rather than inferring it from portal position in the document.
const layers: Element[] = []
const dialogs: HTMLDialogElement[] = []

// A window can have account, admin and peer panels sharing the same space.
const listeners = new Set<() => void>()
export const anyLayerOpen = () => layers.length > 0 || dialogs.length > 0

export function watchLayers(changed: () => void) {
  listeners.add(changed)
  return () => void listeners.delete(changed)
}

function register<T extends Element>(stack: T[], element: T) {
  const first = !anyLayerOpen()
  stack.push(element)
  if (first) listeners.forEach(changed => changed())
  let registered = true
  return () => {
    if (!registered) return
    registered = false
    const index = stack.lastIndexOf(element)
    if (index >= 0) stack.splice(index, 1)
    if (!anyLayerOpen()) listeners.forEach(changed => changed())
  }
}

export const markLayer = (element: Element) => register(layers, element)

// showModal() determines native stacking order, even when an effect deliberately
// opens a consent dialog after its siblings. Ordinary portals cannot cover it.
export const markTopDialog = (dialog: HTMLDialogElement) => register(dialogs, dialog)
export const topDialogOpen = () => dialogs.length > 0

export function topLayer() {
  const native = dialogs.at(-1)
  return native ? (layers.findLast(layer => native.contains(layer)) ?? native) : layers.at(-1)
}

export function layerAbove(element: Element) {
  const top = topLayer()
  return !!top && !top.contains(element)
}

// Null leaves Tab to the browser, including normal movement into and out of a radio group.
export function tabWrap(index: number, count: number, back: boolean): number | null {
  if (count <= 0) return null
  if (index < 0) return back ? count - 1 : 0
  if (back && index === 0) return count - 1
  if (!back && index === count - 1) return 0
  return null
}

type TabEvent = Pick<KeyboardEvent, 'key' | 'shiftKey' | 'defaultPrevented' | 'preventDefault'>

export function keepTabInside(panel: HTMLElement, e: TabEvent) {
  // A nested dialog can bubble a key through a profile sheet even when
  // its portal is elsewhere in the document. The front layer owns Tab.
  if (e.key !== 'Tab' || e.defaultPrevented || layerAbove(panel)) return
  const stops = tabStops(panel)
  // The document reports the host of a protected prompt. Inside its own
  // shadow tree the active element is the actual button or field.
  const root = panel.getRootNode?.()
  const now =
    root && 'activeElement' in root
      ? (root as Document | ShadowRoot).activeElement
      : panel.ownerDocument.activeElement
  const index = stops.findIndex(el => el === now)
  if (index === -1 && now && now !== panel && panel.contains(now)) {
    // A search jump or heading can hold programmatic focus with tabindex=-1. Tab should
    // continue from there, unless that would take it out of the layer.
    const direction = e.shiftKey
      ? Node.DOCUMENT_POSITION_PRECEDING
      : Node.DOCUMENT_POSITION_FOLLOWING
    if (stops.some(el => now.compareDocumentPosition(el) & direction)) return
  }
  const to = tabWrap(index, stops.length, e.shiftKey)
  if (to === null && stops.length) return
  e.preventDefault()
  const next = to === null ? panel : stops[to]
  next.focus({ preventScroll: true })
  if (next !== panel)
    next.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
}

// Run after any replacement has mounted. Don't steal focus from that layer, or raise a
// dismissed phone keyboard by returning to an editor underneath a sheet.
export function restoreLayerFocus(
  before: Element | null,
  avoidEditor = false,
  fallback?: () => Element | null
) {
  if (document.activeElement && document.activeElement !== document.body) return
  const allowed = (el: Element | null): el is HTMLElement =>
    el !== document.body &&
    visibleControl(el) &&
    !layerAbove(el) &&
    !(avoidEditor && (el.isContentEditable || el.matches('input, textarea, select')))
  if (allowed(before)) return before.focus({ preventScroll: true })
  const other = fallback?.() ?? null
  if (allowed(other)) other.focus({ preventScroll: true })
}
