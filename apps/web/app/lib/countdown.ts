import { useCallback, useSyncExternalStore } from 'react'
import { time } from './platform/time'

const finished = () => 0

// Remaining time rounded up to the displayed second. Arm a timer only for its next change.
export const useCountdown = (until: number): number => {
  const remaining = useCallback(
    () => Math.max(0, Math.ceil((until - time().now()) / 1000)) * 1000,
    [until]
  )
  const subscribe = useCallback(
    (changed: () => void) => {
      let stop: (() => void) | undefined
      let active = true
      const next = () => {
        const left = until - time().now()
        if (active && left > 0)
          stop = time().after(left % 1000 || 1000, () => {
            changed()
            next()
          })
      }
      next()
      return () => {
        active = false
        stop?.()
      }
    },
    [until]
  )
  return useSyncExternalStore(subscribe, remaining, finished)
}
