import { useSyncExternalStore } from 'react'

// Whether this window has focus, as its focus and blur events last said.
let focused = true

const subscribe = (changed: () => void) => {
  const set = (on: boolean) => () => {
    focused = on
    changed()
  }
  const [on, off] = [set(true), set(false)]
  focused = document.hasFocus()
  window.addEventListener('focus', on)
  window.addEventListener('blur', off)
  return () => {
    window.removeEventListener('focus', on)
    window.removeEventListener('blur', off)
  }
}

export const useWindowFocused = () =>
  useSyncExternalStore(
    subscribe,
    () => focused,
    () => true
  )
