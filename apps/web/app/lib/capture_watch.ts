// Streamer mode that follows capture software (OBS Studio, XSplit) in the desktop app: it turns on
// while one runs and off again when it stops, unless the person changed it meanwhile.

import type { Scheduler } from './clock'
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
  if (!followCapture.write(on)) return false
  listeners.forEach(changed => changed())
  return true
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

export function pollPrograms(
  clock: Pick<Scheduler, 'after'>,
  scan: () => Promise<boolean>,
  streamer: {
    readonly streamer: boolean
    readonly streamerRevision: number
    setStreamer: (value: boolean) => void
  },
  failed: (broken: boolean) => void
) {
  let state = NOT_WATCHING
  let revision = streamer.streamerRevision
  let generation = 0
  let stopped = false
  let scanning = false
  let cancel = () => {}
  const poll = async () => {
    if (stopped || scanning) return
    scanning = true
    const current = generation
    const running = await scan().catch(() => null)
    scanning = false
    if (stopped) return
    if (current !== generation) {
      void poll()
      return
    }
    failed(running === null)
    if (running !== null) {
      // Even two manual toggles between scans are a choice to keep the current value.
      if (streamer.streamerRevision !== revision) state = { auto: false, held: running }
      const next = afterLook(state, running, streamer.streamer)
      state = next.state
      if (next.set !== null) streamer.setStreamer(next.set)
      revision = streamer.streamerRevision
    }
    cancel = clock.after(CAPTURE_POLL_MS, () => void poll())
  }
  void poll()
  return {
    refresh() {
      generation++
      cancel()
      void poll()
    },
    stop() {
      stopped = true
      cancel()
    },
  }
}

const programChanges = new Set<() => void>()
export const programsSaved = () => programChanges.forEach(refresh => refresh())
export const onProgramsSaved = (refresh: () => void) => {
  programChanges.add(refresh)
  return () => void programChanges.delete(refresh)
}

let failed = false
export const scanFailed = () => failed
export const recordScan = (broken: boolean) => {
  if (broken === failed) return
  failed = broken
  listeners.forEach(changed => changed())
}
