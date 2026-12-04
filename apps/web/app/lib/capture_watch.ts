// Streamer mode that follows capture software (OBS Studio, XSplit) in the desktop app: it turns on
// while one runs and off again when it stops, unless the person changed it meanwhile.

import { jsonObject, jsonOr } from './schema'
import { defineSetting } from './settings'

// How often the desktop app looks for capture software while the setting is on.
export const CAPTURE_POLL_MS = 10_000

// Whether this device turns streamer mode on while capture software runs. Off unless chosen.
export const followCapture = defineSetting<boolean, []>({
  scope: 'device',
  key: () => 'rchat_streamer_capture',
  decode: raw => {
    const data = jsonOr(raw, jsonObject, null)
    return data !== null && data.v === 1 && data.on === true
  },
  encode: on => JSON.stringify({ v: 1, on }),
})

const listeners = new Set<() => void>()

// Hears the choice change on this page.
export const watchFollowCapture = (changed: () => void) => {
  listeners.add(changed)
  return () => void listeners.delete(changed)
}

export const setFollowCapture = (on: boolean) => {
  followCapture.write(on)
  listeners.forEach(changed => changed())
}

// What the watch remembers between looks: whether it turned streamer mode on itself, and whether
// the person turned it off while capture ran, which holds until capture stops.
export interface CaptureState {
  auto: boolean
  held: boolean
}

export const NOT_WATCHING: CaptureState = { auto: false, held: false }

// The next state after a look that found capture software `running` while streamer mode is
// `streamer`, and what to do to streamer mode: turn it on or off, or leave it.
export const afterLook = (
  state: CaptureState,
  running: boolean,
  streamer: boolean
): { state: CaptureState; set: boolean | null } => {
  if (!running) return { state: NOT_WATCHING, set: state.auto && streamer ? false : null }
  if (streamer) return { state, set: null }
  // Off while capture runs: turned off by the person after the watch turned it on.
  if (state.auto || state.held) return { state: { auto: false, held: true }, set: null }
  return { state: { auto: true, held: false }, set: true }
}
