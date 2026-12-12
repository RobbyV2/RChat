import type { Cancel, Time } from './clock'

// A timer keeps the unread part of a toast's lifetime when the reader pauses it.
// Callers choose one clock for both the starting point and all subsequent reads.
export interface NoticeTimer {
  left: number
  since: number | null
}

export const toastTimer = (left: number, now: number, paused: boolean): NoticeTimer => ({
  left,
  since: paused ? null : now,
})

export const timeLeft = (timer: NoticeTimer, now: number) =>
  timer.since === null ? timer.left : Math.max(0, timer.left - Math.max(0, now - timer.since))

export const pauseTimer = (timer: NoticeTimer, now: number): NoticeTimer =>
  timer.since === null ? timer : { left: timeLeft(timer, now), since: null }

export const resumeTimer = (timer: NoticeTimer, now: number): NoticeTimer =>
  timer.since === null ? { left: timer.left, since: now } : timer

// A standalone action toast runs only while its effect is mounted and unpaused.
// The cleanup returned by each run freezes the remaining time, including on a remount.
export function toastCountdown(clock: Time, duration: number, dismiss: () => void) {
  let timer = toastTimer(duration, clock.elapsed(), true)
  let running: Cancel | undefined
  let done = false
  return () => {
    if (running || done) return running
    timer = resumeTimer(timer, clock.elapsed())
    const cancel = clock.after(timer.left, () => {
      done = true
      running = undefined
      dismiss()
    })
    const pause = () => {
      if (running !== pause) return
      cancel()
      running = undefined
      timer = pauseTimer(timer, clock.elapsed())
    }
    running = pause
    return pause
  }
}
