'use client'

import { useCallback, useSyncExternalStore } from 'react'

export const COARSE_QUERY = '(pointer: coarse)'

// The snapshot before hydration is fixed, even when the client has a different viewport.
export function useMedia(query: string, before = false) {
  const subscribe = useCallback(
    (cb: () => void) => {
      const mq = window.matchMedia(query)
      mq.addEventListener('change', cb)
      return () => mq.removeEventListener('change', cb)
    },
    [query]
  )
  return useSyncExternalStore(
    subscribe,
    () => window.matchMedia(query).matches,
    () => before
  )
}
