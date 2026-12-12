import { createClicks, createKonami, type Egg, type FocusKind } from './eggs'
import type { FxTab } from './tab'

export type Weather = 'rain' | 'snow' | 'party'
const TEXT = [
  'input',
  'textarea',
  'select',
  '[contenteditable]',
  '[role~="textbox"]',
  '[role~="searchbox"]',
  '[role~="combobox"]',
  '[role~="spinbutton"]',
].join(',')
const COMPOSITE = [
  'tree',
  'treegrid',
  'menu',
  'menubar',
  'menuitem',
  'listbox',
  'option',
  'grid',
  'gridcell',
  'tablist',
  'tab',
  'slider',
  'radiogroup',
  'radio',
  'toolbar',
  'application',
]
  .map(role => `[role~="${role}"]`)
  .join(',')

export function focusKind(node: Element | null): FocusKind {
  if (!node || node.tagName === 'BODY' || node.tagName === 'HTML') return 'body'
  if (node.closest(TEXT) || node.shadowRoot) return 'text'
  return node.closest(COMPOSITE) ? 'composite' : 'plain'
}

// One explicit binding per app shell. The logo and account tile call the two click
// handlers directly, so clicks on someone else's avatar can never advance the count.
export function bindFxCommands(tab: FxTab, root: HTMLElement, credits: () => void) {
  const doc = root.ownerDocument
  let code = createKonami()
  let logo = createClicks(7, 3000)
  let avatar = createClicks(5, 2000)
  let rotation: Animation | null = null
  let disposed = false
  const stop = () => {
    code = createKonami()
    logo = createClicks(7, 3000)
    avatar = createClicks(5, 2000)
    rotation?.cancel()
    rotation = null
  }
  const available = (whole = false) => {
    if (disposed || !root.isConnected || !tab.enabled('eggs', whole)) return false
    const host = tab.host()
    return !host || host.handle.enabled('eggs', whole)
  }
  const turn = (node: HTMLElement, angle: number, duration: number) => {
    if (!available(true) || !node.animate) return false
    const host = tab.host()
    return tab.runtime.whenMoving('eggs', rotate => {
      if (!available(true) || tab.host() !== host || !node.isConnected) return
      rotation?.cancel()
      const playing = rotate(node, angle, duration)
      rotation = playing
      playing.onfinish = () => {
        if (rotation === playing) rotation = null
      }
    })
  }
  const perform = (egg: Egg) => {
    if (!available()) return false
    const host = tab.host()
    switch (egg) {
      case 'barrel_roll':
        return turn(root, 360, 1000)
      case 'tilt':
        return turn(root, 2, 10_000)
      case 'flip':
        return host?.handle.area === 'list' && turn(host.root, 180, 5000)
      case 'digital_rain':
        return host?.handle.play({ kind: 'eggs', effect: 'digital' }) ?? false
      case 'y1999':
        tab.celebrate1999()
        host?.handle.play({ kind: 'eggs', effect: 'fireworks' })
        return true
      case 'sandwich':
        tab.scope()?.account.store.getState().showToast('Okay. 🥪')
        return true
      case 'credits':
        credits()
        return true
      case 'konami':
        return tab.style.minute()
    }
  }
  const key = (event: KeyboardEvent) => {
    const focus = focusKind(doc.activeElement)
    if (
      focus === 'text' ||
      focus === 'composite' ||
      event.defaultPrevented ||
      event.isComposing ||
      event.repeat ||
      event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      !/^(?:Arrow(?:Up|Down|Left|Right)|[aAbB])$/.test(event.key)
    ) {
      code = createKonami()
      return
    }
    if (!available()) {
      code = createKonami()
      return
    }
    if (code(event.key, focus, tab.clock.elapsed())) perform('konami')
  }
  doc.addEventListener('keydown', key)
  const off = tab.onInterrupt(stop)
  return {
    perform,
    available,
    weather(effect: Weather) {
      if (disposed || !root.isConnected) return false
      const host = tab.host()
      return (
        host?.handle.play(
          { kind: 'manual', effect },
          effect === 'party' ? (duration, party) => party(root, duration) : undefined
        ) ?? false
      )
    },
    logoClick() {
      if (available() && logo(tab.clock.elapsed())) perform('credits')
    },
    ownAvatarClick(node: HTMLElement) {
      if (root.contains(node) && available(true) && avatar(tab.clock.elapsed()))
        turn(node, 360, 1000)
    },
    dispose() {
      disposed = true
      off()
      stop()
      doc.removeEventListener('keydown', key)
    },
  }
}

export type FxCommands = ReturnType<typeof bindFxCommands>
