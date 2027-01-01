// The one gate in front of the microphone of every call on this device. In voice activity it stays
// open, except while a push to mute key is held; in push to talk it opens while a push to talk key
// is held and closes `release` ms after the last one is let go. Several keys bound to one action
// hold it until the last is let go.

import type { Cancel, Scheduler } from './clock'
import type { HoldAction, VoiceInput } from './voice_input'
import { DEFAULT_VOICE_INPUT, KEY_ACTIONS, sameBind } from './voice_input'
import { time } from './platform/time'

// What a call reads: whether its microphone may send now, and when that changes.
export interface MicGateView {
  open(): boolean
  subscribe(fn: () => void): Cancel
}

// A gate that never closes, for media outside a call's settings (tests, previews).
export const OPEN_GATE: MicGateView = { open: () => true, subscribe: () => () => {} }

// The microphone `track` sends while its owner is not muted and the gate is open.
export const gateMic = (track: MediaStreamTrack | undefined, muted: boolean, gate: MicGateView) => {
  if (track) track.enabled = !muted && gate.open()
}

export class MicGate implements MicGateView {
  private input: VoiceInput = DEFAULT_VOICE_INPUT
  private recording = false
  private held = new Map<HoldAction, Set<string>>()
  private closing: Cancel | null = null
  private listeners = new Set<() => void>()

  constructor(private readonly time: Scheduler) {}

  settings(): VoiceInput {
    return this.input
  }

  configure(input: VoiceInput) {
    const prior = this.input
    if (prior === input) return
    if (
      prior.mode === input.mode &&
      prior.release === input.release &&
      prior.sounds === input.sounds &&
      prior.direct === input.direct &&
      prior.noise === input.noise &&
      prior.sensitivity.mode === input.sensitivity.mode &&
      prior.sensitivity.level === input.sensitivity.level &&
      KEY_ACTIONS.every(action => {
        const a = prior.binds[action]
        const b = input.binds[action]
        return a.length === b.length && a.every((bind, i) => sameBind(bind, b[i]))
      })
    )
      return
    this.input = input
    this.clearHolds()
    this.changed()
  }

  recordingKeys() {
    return this.recording
  }

  setRecording(recording: boolean) {
    if (this.recording === recording) return
    this.recording = recording
    this.clearHolds()
    this.changed()
  }

  // Whether the push to talk keys hold the microphone open (or the release delay still runs).
  talking(): boolean {
    return this.holding('talk') || this.closing !== null
  }

  open(): boolean {
    return this.input.mode === 'ptt' ? this.talking() : !this.holding('mute')
  }

  holding(action: HoldAction): boolean {
    return (this.held.get(action)?.size ?? 0) > 0
  }

  press(action: HoldAction, source: string) {
    const set = this.held.get(action) ?? new Set<string>()
    if (set.has(source)) return
    set.add(source)
    this.held.set(action, set)
    if (action === 'talk') this.stopClosing()
    this.changed()
  }

  release(action: HoldAction, source: string) {
    const set = this.held.get(action)
    if (!set?.delete(source) || set.size > 0) return
    if (action === 'talk' && this.input.mode === 'ptt') {
      this.stopClosing()
      this.closing = this.time.after(this.input.release, () => {
        this.closing = null
        this.changed()
      })
    }
    this.changed()
  }

  // Lets go of everything at once, with no release delay: the window lost the focus, the page
  // was hidden, or a key's release can no longer arrive.
  releaseAll() {
    const any = [...this.held.values()].some(s => s.size > 0) || this.closing !== null
    this.clearHolds()
    if (any) this.changed()
  }

  subscribe(fn: () => void): Cancel {
    this.listeners.add(fn)
    return () => void this.listeners.delete(fn)
  }

  private clearHolds() {
    this.held.clear()
    this.stopClosing()
  }

  private stopClosing() {
    this.closing?.()
    this.closing = null
  }

  private changed() {
    for (const fn of [...this.listeners]) fn()
  }
}

// This device's gate, set from its voice input setting.
export const micGate = new MicGate(time())
