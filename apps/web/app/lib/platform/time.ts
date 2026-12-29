import { FRAME_MS, type Time } from '../clock'

// The device's own clock and timers. The globals are read on each call.
export const deviceTime: Time = {
  now: () => Date.now(),
  elapsed: () => performance.now(),
  after(ms, fn) {
    const id = setTimeout(fn, ms)
    return () => clearTimeout(id)
  },
  every(ms, fn) {
    const id = setInterval(fn, ms)
    return () => clearInterval(id)
  },
  frame(fn) {
    if (typeof requestAnimationFrame !== 'function') {
      const id = setTimeout(() => fn(performance.now()), FRAME_MS)
      return () => clearTimeout(id)
    }
    const id = requestAnimationFrame(fn)
    return () => cancelAnimationFrame(id)
  },
  deadline(ms) {
    if (typeof AbortSignal.timeout === 'function') return AbortSignal.timeout(ms)
    const controller = new AbortController()
    deviceTime.after(ms, () =>
      controller.abort(new DOMException('The operation timed out.', 'TimeoutError'))
    )
    return controller.signal
  },
}

let current: Time = deviceTime

// Forwards to the time in use, so what took it earlier (a session, a module) follows a change.
const inUse: Time = {
  now: () => current.now(),
  elapsed: () => current.elapsed(),
  after: (ms, fn) => current.after(ms, fn),
  every: (ms, fn) => current.every(ms, fn),
  frame: fn => current.frame(fn),
  deadline: ms => current.deadline(ms),
}

// The time in use: the device's, unless a test registered its own.
export const time = () => inUse

export const setTime = (next: Time = deviceTime) => {
  current = next
}
