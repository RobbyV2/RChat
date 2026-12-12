import { useSyncExternalStore } from 'react'
import { useStore } from '../client/react'
import { motionPower, type MotionPower } from '../platform/motion_power'
import { motionAllowed, type AnimPrefs, type MotionMode } from './setting'
import type { SlotId } from './slots'
import { blurringNow, liveNow, watchLive } from './wire'

const REDUCED = '(prefers-reduced-motion: reduce)'

let cached: { match: Window['matchMedia']; list: MediaQueryList } | null = null

// The device's reduced-motion query, made once per `matchMedia`.
const reducedQuery = (): MediaQueryList | null => {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return null
  if (cached?.match !== window.matchMedia)
    cached = { match: window.matchMedia, list: window.matchMedia(REDUCED) }
  return cached.list
}

// A long member list should still attach just one listener to each browser signal.
function sharedWatch(attach: (tell: () => void) => () => void) {
  const listeners = new Set<() => void>()
  let stop: (() => void) | undefined
  return (changed: () => void) => {
    listeners.add(changed)
    stop ??= attach(() => {
      for (const listener of [...listeners]) listener()
    })
    return () => {
      listeners.delete(changed)
      if (listeners.size) return
      stop?.()
      stop = undefined
    }
  }
}

export const watchReducedMotion = sharedWatch(changed => {
  const mq = reducedQuery()
  if (mq?.addEventListener) {
    mq.addEventListener('change', changed)
    return () => mq.removeEventListener('change', changed)
  }
  mq?.addListener?.(changed)
  return () => mq?.removeListener?.(changed)
})
export const reducedMotionNow = () => reducedQuery()?.matches ?? false

const watchNothing = () => () => {}
const no = () => false

// Whether the device asks for reduced motion; watched only while `asked`.
export function useReducedMotion(asked = true) {
  return useSyncExternalStore(
    asked ? watchReducedMotion : watchNothing,
    asked ? reducedMotionNow : no,
    no
  )
}

const normal = (): MotionPower => 'normal'
const checking = (): MotionPower => 'checking'
const visibility = (): MotionPower =>
  typeof document !== 'undefined' && document.visibilityState === 'hidden' ? 'hidden' : 'normal'
const watchVisibility = sharedWatch(changed => {
  document.addEventListener('visibilitychange', changed)
  return () => document.removeEventListener('visibilitychange', changed)
})

// Start still during hydration. All animated pictures, dialogs and settings share one sample.
export function useMotionDevice(motion: AnimPrefs['motion'], active = true) {
  const follow = motion === 'device'
  const reduced = useReducedMotion(active && follow)
  const sample = active && follow && !reduced
  const manual = active && !follow
  const power = useSyncExternalStore(
    sample ? motionPower.subscribe : manual ? watchVisibility : watchNothing,
    sample ? motionPower.snapshot : manual ? visibility : normal,
    sample ? checking : normal
  )
  return { reduced, power }
}

// How much may move for the shown account on this device (see `motionAllowed`).
export function useMotionAllowed(active = true): MotionMode {
  const motion = useStore(s => s.anim.motion)
  const { reduced, power } = useMotionDevice(motion, active)
  return active ? motionAllowed(motion, reduced, power) : 'off'
}

// Whether `slot` moves now: a screen picks its moving or still look with it.
export function useSlotPlays(slot: SlotId) {
  const plays = () => liveNow().has(slot)
  return useSyncExternalStore(watchLive, plays, plays)
}

// Whether the backdrop of `slot` blurs now.
export function useSlotBlurs(slot: SlotId) {
  const blurs = () => blurringNow().has(slot)
  return useSyncExternalStore(watchLive, blurs, blurs)
}
