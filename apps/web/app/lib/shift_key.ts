import { create } from 'zustand'

// Whether Shift is held, for message toolbars that show every action meanwhile. One set of window
// listeners for every watcher.
export const useShiftHeld = create<{ held: boolean }>(() => ({ held: false }))

let watchers = 0
let unlisten: (() => void) | null = null

export const watchShift = () => {
  watchers += 1
  if (watchers === 1 && typeof window !== 'undefined') {
    const key = (e: KeyboardEvent) => {
      if (useShiftHeld.getState().held !== e.shiftKey) useShiftHeld.setState({ held: e.shiftKey })
    }
    const off = () => useShiftHeld.setState({ held: false })
    window.addEventListener('keydown', key)
    window.addEventListener('keyup', key)
    window.addEventListener('blur', off)
    unlisten = () => {
      window.removeEventListener('keydown', key)
      window.removeEventListener('keyup', key)
      window.removeEventListener('blur', off)
      off()
    }
  }
  return () => {
    watchers -= 1
    if (watchers === 0) {
      unlisten?.()
      unlisten = null
    }
  }
}
