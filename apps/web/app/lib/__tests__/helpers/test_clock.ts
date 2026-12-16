import { ManualTime, flush } from '../../clock'
import { deviceTime, setTime } from '../../platform/time'
import { own } from './fixture'

// The runtime's own timer, taken before any test can replace it.
const realTimeout = setTimeout

// How many looks a wait of budget `ms` gets. The budget counts looks, never time, so a slow
// machine gets as many as a fast one.
export const looksIn = (ms: number, each: number) => Math.max(1, Math.ceil(ms / each))

// Waits until `ok()` holds, however slow the machine is, giving the work it waits for a turn of
// the event loop between looks. A wait that never ends fails with `what` after `ms / 2` looks,
// so it cannot outlive its test.
export const waitUntil = async (
  ok: () => boolean | Promise<boolean>,
  what = 'condition',
  ms = 50_000
) => {
  let left = looksIn(ms, 2)
  while (!(await ok())) {
    if ((left -= 1) < 0) throw new Error(`gave up waiting for ${what}`)
    await new Promise<void>(done => realTimeout(done, 2))
  }
}

// A clock the test moves by hand, in use until the test (or the file, made outside a test) ends.
// Every session runs on it, also the ones made before. It starts at the device's time, and the
// timers it still holds at the end go on with the device's.
export function testClock(start = Date.now()) {
  const clock = new ManualTime(start)
  setTime(clock)
  active = clock
  return own(clock, () => {
    setTime()
    active = null
    clock.release(deviceTime)
  })
}

let active: ManualTime | null = null

// The test clock in use, if the test set one.
export const activeClock = () => active

export { ManualTime, flush }
