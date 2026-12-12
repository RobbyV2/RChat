import { useCallback, useSyncExternalStore } from 'react'
import { time } from './platform/time'

const finished = () => 0

// Remaining milliseconds rounded up to the displayed unit. Arm a timer only for its next change.
export const useCountdown = (until: number, step = 1000): number => {
  const remaining = useCallback(
    () => Math.max(0, Math.ceil((until - time().now()) / step)) * step,
    [until, step]
  )
  const subscribe = useCallback(
    (changed: () => void) => {
      let stop: (() => void) | undefined
      let active = true
      const next = () => {
        const left = until - time().now()
        if (active && left > 0)
          stop = time().after(left % step || step, () => {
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
    [until, step]
  )
  return useSyncExternalStore(subscribe, remaining, finished)
}
