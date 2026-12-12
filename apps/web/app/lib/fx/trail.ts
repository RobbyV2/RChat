import type { FxHost, FxTab } from './tab'

// Only bind this to an anniversary viewport. Keep at most five small decorations,
// with no idle frames or global pointer tracking. The existing layer clips them.
export function bindTrail(tab: FxTab, host: FxHost, layer: HTMLElement) {
  const fine = window.matchMedia('(pointer: fine)')
  const sparks = new Map<HTMLElement, Animation>()
  let last = -Infinity
  let generation = 0
  let closed = false
  const clear = () => {
    generation++
    for (const [node, animation] of sparks) {
      node.remove()
      animation.cancel()
    }
    sparks.clear()
  }
  const allowed = () =>
    !closed &&
    fine.matches &&
    layer.isConnected &&
    host.handle.enabled('trail', true) &&
    !document.activeElement?.closest('[data-composer]')
  const move = (e: PointerEvent) => {
    if (!e.isPrimary || e.pointerType === 'touch' || e.buttons || !allowed()) return
    const now = tab.clock.elapsed()
    if (now - last < 100 || sparks.size >= 5) return
    last = now
    const { clientX, clientY } = e
    const turn = generation
    tab.runtime.whenMoving('trail', spark => {
      if (turn !== generation || !allowed() || !layer.animate || sparks.size >= 5) return
      const box = layer.getBoundingClientRect()
      const x = clientX - box.left
      const y = clientY - box.top
      if (x < 0 || x > box.width || y < 0 || y > box.height) return
      const node = layer.ownerDocument.createElement('span')
      node.className = 'absolute left-0 top-0 text-xs pointer-events-none'
      node.textContent = '✨'
      const animation = spark(node, x, y)
      sparks.set(node, animation)
      animation.onfinish = () => {
        sparks.delete(node)
        node.remove()
      }
      layer.appendChild(node)
    })
  }
  const off = tab.onInterrupt(clear)
  fine.addEventListener('change', clear)
  host.root.addEventListener('pointermove', move, { passive: true })
  host.root.addEventListener('pointerleave', clear)
  return () => {
    closed = true
    off()
    fine.removeEventListener('change', clear)
    host.root.removeEventListener('pointermove', move)
    host.root.removeEventListener('pointerleave', clear)
    clear()
  }
}
