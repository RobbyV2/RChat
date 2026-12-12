import type { Cancel, Time } from '../clock'
import { newYearCountdown } from './moments'

// Keep one timer for the tab, including when there are several headers. Only a
// visible countdown may end in fireworks. A late wake from sleep never replays it.
export function midnight(clock: Time, changed: () => void, celebrate: () => void) {
  let cancel: Cancel | null = null
  let seconds: number | null = null
  let boundary: number | null = null
  const update = (value: number | null) => {
    if (seconds === value) return
    seconds = value
    changed()
  }
  const tick = () => {
    cancel = null
    const now = new Date(clock.now())
    const left = newYearCountdown(now)
    if (left !== null) {
      boundary = now.getTime() + left * 1000 - now.getMilliseconds()
      update(left)
      cancel = clock.after(1000 - now.getMilliseconds(), tick)
      return
    }
    const elapsed = boundary === null ? null : now.getTime() - boundary
    boundary = null
    update(null)
    if (elapsed !== null && elapsed >= 0 && elapsed < 1500) celebrate()
    if (now.getMonth() !== 11 || now.getDate() !== 31) return
    const start = new Date(now.getFullYear(), 11, 31, 23, 59, 50)
    const delay = start.getTime() - now.getTime()
    if (delay > 0) cancel = clock.after(delay, tick)
  }
  return {
    seconds: () => seconds,
    sync(visible: boolean) {
      cancel?.()
      cancel = null
      if (visible) tick()
      else {
        boundary = null
        update(null)
      }
    },
  }
}
