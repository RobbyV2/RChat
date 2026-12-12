import type { FrameFocus } from '../frames/focus'
import type { EditorFrame } from './session'

// Adopt an already loaded bootstrap frame. The bootstrap owns the other end of
// the channel and all package execution. A readable document is a policy failure.
export function bindEditorFrame(
  element: HTMLIFrameElement,
  port: MessagePort,
  guard: FrameFocus,
  host: {
    readonly pageId: string
    place(): HTMLElement | null
    changed(): void
    receive(data: unknown): void
    policyFailure(): void
  }
): EditorFrame {
  const doc = element.ownerDocument
  let removed = false
  function fail() {
    remove()
    host.policyFailure()
  }
  const watch: { stop?: () => void } = {}
  function remove() {
    if (removed) return
    removed = true
    element.removeEventListener('load', fail)
    watch.stop?.()
    port.onmessage = null
    port.onmessageerror = null
    port.close()
    element.remove()
  }
  const path = '/engine/' + host.pageId + '.html'
  const web = doc.location.origin + '/frame' + path
  const bundled = ['rchat-frame://localhost', 'http://rchat-frame.localhost'].some(
    scheme => element.src === scheme + path
  )
  if (
    !/^[a-f0-9]{16}$/.test(host.pageId) ||
    (!bundled && element.src !== web) ||
    (bundled && !element.hasAttribute('sandbox')) ||
    !element.isConnected ||
    !element.contentWindow ||
    element.contentDocument !== null ||
    element.hasAttribute('srcdoc') ||
    element.hasAttribute('credentialless') ||
    element.referrerPolicy !== 'no-referrer' ||
    element.allow !== '' ||
    (element.hasAttribute('sandbox') && element.sandbox.value !== 'allow-scripts')
  ) {
    fail()
    throw new TypeError("This site doesn't serve the editor's frame page with its policy.")
  }
  watch.stop = guard.observe(element, host.changed)
  element.addEventListener('load', fail, { once: true })
  port.onmessage = event => {
    if (removed) return
    if (event.ports.length) {
      for (const extra of event.ports) extra.close()
      return fail()
    }
    host.receive(event.data)
  }
  port.onmessageerror = fail
  return {
    send(packet) {
      if (!removed) port.postMessage(packet)
    },
    input(state) {
      element.inert = state !== 'live'
      element.style.visibility = state === 'opening' ? 'hidden' : 'visible'
      element.style.display = state === 'draining' ? 'none' : ''
      element.setAttribute('aria-busy', state === 'opening' ? 'true' : 'false')
    },
    focused: () => doc.activeElement === element,
    focus: () => guard.enter(element),
    focusOutside: () => guard.leave(element, host.place()),
    remove,
  }
}

// On an inert frame pointer events reach the field's own place. Activate on
// pointer-down so a drag can start on the first touch.
export function editorActivation(
  place: HTMLElement,
  element: HTMLIFrameElement,
  activate: (point?: { x: number; y: number }) => boolean,
  signal: AbortSignal
) {
  place.addEventListener(
    'pointerdown',
    event => {
      if (event.target !== place || !event.isTrusted || !event.isPrimary || event.button !== 0)
        return
      const rect = element.getBoundingClientRect()
      const x = event.clientX - rect.left
      const y = event.clientY - rect.top
      if (x < 0 || y < 0 || x >= rect.width || y >= rect.height) return
      if (activate({ x, y })) event.preventDefault()
    },
    { signal }
  )
  place.addEventListener(
    'keydown',
    event => {
      if (
        event.target === place &&
        event.isTrusted &&
        event.key === 'Enter' &&
        !event.repeat &&
        activate()
      )
        event.preventDefault()
    },
    { signal }
  )
}
