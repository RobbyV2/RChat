// Browser power preferences stay on this page. Only the current motion policy reaches the UI.
import type { Cancel, Scheduler } from '../clock'
import { measureRefresh, PREROLL_FRAMES } from '../fx/particles'
import { time } from './time'

interface Source {
  addEventListener(type: string, listener: () => void): void
  removeEventListener(type: string, listener: () => void): void
}

type Battery = Source & { charging: boolean; level: number }
type Connection = Source & { saveData?: boolean }

interface PowerSignals {
  page?: Source & { visibilityState: string }
  connection?: Connection
  saving?: Source & { matches: boolean }
  battery?: () => Promise<Battery>
}

export type MotionPower = 'checking' | 'normal' | 'saving' | 'hidden'

// The browser may expose an API but reject the read in a sandboxed view.
const available = <T>(read: () => T) => {
  try {
    return read()
  } catch {
    return undefined
  }
}

const browserSignals = (): PowerSignals => {
  if (typeof window === 'undefined') return {}
  const nav = window.navigator as Navigator & {
    getBattery?: () => Promise<Battery>
    connection?: Connection
  }
  return {
    page: window.document,
    connection: available(() => nav?.connection),
    saving: available(() =>
      window.matchMedia?.('(prefers-reduced-data: reduce), (update: slow), (update: none)')
    ),
    battery: available(() => nav?.getBattery?.bind(nav)),
  }
}

// Some systems expose low power mode only as a frame rate cap. Take a short sample in the
// foreground, and repeat when returning to the page. Never poll the battery or keep a loop idle.
export function motionPowerSource(source: () => PowerSignals, clock: Pick<Scheduler, 'frame'>) {
  let state: MotionPower = 'checking'
  let disconnect: Cancel | undefined
  const listeners = new Set<() => void>()
  const report = (next: MotionPower) => {
    if (state === next) return
    state = next
    for (const listener of [...listeners]) listener()
  }

  const connect = () => {
    const { page, connection, saving, battery } = source()
    const cleanups: Cancel[] = []
    let plugged: Battery | undefined
    let closed = false
    let frame: Cancel | undefined
    let capped: boolean | undefined
    const sample = () => {
      let last: number | undefined
      const gaps: number[] = []
      const tick = (now: number) => {
        if (closed) return
        if (last !== undefined) gaps.push(now - last)
        last = now
        if (gaps.length < PREROLL_FRAMES) {
          frame = clock.frame(tick)
          return
        }
        frame = undefined
        capped = measureRefresh(gaps)?.capped ?? false
        update()
      }
      frame = clock.frame(tick)
    }
    const update = () => {
      if (closed) return
      const low = plugged?.charging === false && plugged.level >= 0 && plugged.level < 0.2
      const hidden = page?.visibilityState === 'hidden'
      if (hidden || low || connection?.saveData === true || saving?.matches) {
        frame?.()
        frame = undefined
        capped = undefined
        report(hidden ? 'hidden' : 'saving')
      } else if (capped === undefined) {
        if (!frame) sample()
        report('checking')
      } else report(capped ? 'saving' : 'normal')
    }
    const reconsider = () => {
      // Plugging in can release an OS frame cap without hiding the app.
      capped = undefined
      update()
    }
    const listen = (signal: Source | undefined, type: string, changed = update) => {
      if (!signal?.addEventListener) return
      signal.addEventListener(type, changed)
      cleanups.push(() => signal.removeEventListener(type, changed))
    }

    listen(page, 'visibilitychange')
    listen(saving, 'change')
    listen(connection, 'change')
    update()
    if (battery) {
      void Promise.resolve()
        .then(() => (closed ? undefined : battery()))
        .then(manager => {
          if (!manager || closed) return
          plugged = manager
          listen(manager, 'levelchange')
          listen(manager, 'chargingchange', reconsider)
          update()
        })
        .catch(() => {
          // A permissions policy can withhold Battery Status. Other signals still apply.
        })
    }
    return () => {
      closed = true
      frame?.()
      for (const stop of cleanups) stop()
    }
  }

  return {
    snapshot: () => state,
    subscribe(listener: () => void) {
      disconnect ??= connect()
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
        if (listeners.size) return
        disconnect?.()
        disconnect = undefined
        state = 'checking'
      }
    },
  }
}

export const motionPower = motionPowerSource(browserSignals, time())
