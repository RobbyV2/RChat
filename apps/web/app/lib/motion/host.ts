// Turns the engine on and off for the shown account's setting. With animations off nothing of the
// engine is loaded or left running.
import { motionMode, type AnimPrefs } from './setting'
import type { MotionPower } from '../platform/motion_power'
import { setPlayer } from './wire'

let asked = 0

export type Load = () => Promise<Pick<typeof import('./start'), 'start'>>
const load: Load = () => import('./start')

// The CSS indicators and sheet fallback also need the policy while the engine is absent.
const policy = (mode: ReturnType<typeof motionMode> | null) => {
  if (typeof document === 'undefined' || !document.documentElement) return
  if (mode) document.documentElement.setAttribute('data-motion-policy', mode)
  else document.documentElement.removeAttribute('data-motion-policy')
}

export const applyMotion = async (
  prefs: AnimPrefs,
  device: boolean | { reduced: boolean; power: MotionPower },
  from: Load = load
) => {
  const turn = ++asked
  const mode =
    typeof device === 'boolean'
      ? motionMode(prefs, device)
      : motionMode(prefs, device.reduced, device.power)
  policy(mode)
  if (mode === 'off') {
    setPlayer(null)
    return
  }
  // Do not leave a full-motion player running during an asynchronous switch to fades.
  if (mode === 'reduced') setPlayer(null)
  try {
    const { start } = await from()
    if (turn !== asked) return
    setPlayer(() =>
      start({ style: prefs.style, custom: prefs.custom, reduced: mode === 'reduced' })
    )
  } catch {
    // Motion is optional even when an offline tab cannot load the engine.
    if (turn === asked) setPlayer(null)
  }
}

export const stopMotion = () => {
  asked++
  policy(null)
  setPlayer(null)
}
