import type { Live } from '../place/live'

// A value that changes, with calls when it does: the trust state of a connection and the device's
// checks, for screens to read through `useLive`. It needs no store library, so the modules that
// hold trust load without the page.
export interface Cell<T> extends Live<T> {
  set: (next: T | ((now: T) => T)) => void
}

export const cell = <T>(initial: T): Cell<T> => {
  let value = initial
  const listeners = new Set<() => void>()
  return {
    get: () => value,
    initial: () => initial,
    set: next => {
      const made = typeof next === 'function' ? (next as (now: T) => T)(value) : next
      if (Object.is(made, value)) return
      value = made
      for (const listener of [...listeners]) listener()
    },
    subscribe: changed => {
      listeners.add(changed)
      return () => void listeners.delete(changed)
    },
  }
}
