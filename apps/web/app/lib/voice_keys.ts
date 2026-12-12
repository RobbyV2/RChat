// What the keys bound to voice actions do while the page has the focus.

import { micGate, type MicGate } from './mic_gate'
import type { VoiceDevices } from './voice_devices'
import { playVoice } from './voice_output'
import { time } from './platform/time'
import {
  VOICE_INPUT,
  actionsFor,
  isHold,
  pressStarts,
  releaseEnds,
  typingKey,
  type Bind,
  type KeyPress,
  type PressAction,
  type VoiceInput,
} from './voice_input'

const sourceOf = (bind: Bind) => JSON.stringify(bind)

// What a press of a bound key asks for, once per press. Null outside a call: nothing is taken.
export type VoiceAct = ((action: PressAction) => void) | null

// Holds or lets go of the hold actions and runs the press actions that `starts` or `ends`.
const feed = (
  gate: MicGate,
  type: 'down' | 'up',
  starts: (bind: Bind) => boolean,
  ends: (bind: Bind) => boolean,
  act: VoiceAct,
  repeat = false
): boolean => {
  if (!act || gate.recordingKeys()) return false
  const input = gate.settings()
  let taken = false
  for (const action of actionsFor(input.mode)) {
    for (const bind of input.binds[action]) {
      if (isHold(action)) {
        if (type === 'down' && starts(bind)) {
          if (!repeat) gate.press(action, sourceOf(bind))
          taken = true
        } else if (type === 'up' && ends(bind) && gate.holding(action)) {
          gate.release(action, sourceOf(bind))
          taken = true
        }
      } else if (starts(bind)) {
        if (type === 'down' && !repeat) act(action)
        taken = true
      }
    }
  }
  return taken
}

// Feeds a key going down or up. `typing`: a text field has the focus, so keys that type stay
// typing. True when a bound key was taken.
export const voiceKey = (
  gate: MicGate,
  type: 'down' | 'up',
  e: KeyPress,
  typing: boolean,
  act: VoiceAct,
  reserved: (bind: Bind) => boolean = () => false
): boolean =>
  feed(
    gate,
    type,
    bind => !reserved(bind) && pressStarts(bind, e) && !(typing && typingKey(bind)),
    bind => releaseEnds(bind, e.code),
    act,
    e.repeat
  )

// Middle, back and forward in the focused desktop app.
export const voiceMouse = (gate: MicGate, button: number, down: boolean, act: VoiceAct) => {
  const is = (bind: Bind) => bind.kind === 'mouse' && bind.button === button
  return feed(gate, down ? 'down' : 'up', is, is, act)
}

// Feeds a gamepad button going down or up.
export const voicePad = (gate: MicGate, button: number, down: boolean, act: VoiceAct) => {
  const is = (bind: Bind) => bind.kind === 'pad' && bind.button === button
  feed(gate, down ? 'down' : 'up', is, is, act)
}

// The buttons of every gamepad held now.
export const padButtons = (pads: readonly (Gamepad | null)[]): Set<number> => {
  const held = new Set<number>()
  for (const pad of pads)
    pad?.buttons.forEach((b, i) => {
      if (b.pressed) held.add(i)
    })
  return held
}

export const usesPad = (input: VoiceInput) =>
  actionsFor(input.mode).some(a => input.binds[a].some(b => b.kind === 'pad'))

const TEXT_INPUTS = new Set([
  'text',
  'search',
  'email',
  'url',
  'tel',
  'password',
  'number',
  'date',
  'time',
])

// Whether `target` takes typed text.
export const typesText = (target: EventTarget | null): boolean => {
  if (typeof HTMLElement === 'undefined' || !(target instanceof HTMLElement)) return false
  if (target.isContentEditable) return true
  if (target instanceof HTMLTextAreaElement) return true
  return target instanceof HTMLInputElement && TEXT_INPUTS.has(target.type)
}

export const loadVoiceInput = (gate: MicGate = micGate) => gate.configure(VOICE_INPUT.read())

export const saveVoiceInput = (input: VoiceInput, gate: MicGate = micGate) => {
  VOICE_INPUT.write(input)
  gate.configure(input)
}

// Push-to-talk feedback belongs to this call's output. Oscillators never
// connect to the system destination, even while a new route is pending.
export class TalkSounds {
  private context: AudioContext | null = null
  private destination: MediaStreamAudioDestinationNode | null = null
  private disconnect: (() => void) | null = null
  private playing = false
  private pending: { opening: boolean; at: number } | null = null

  constructor(private devices: VoiceDevices) {}

  tone(opening: boolean) {
    try {
      const context = (this.context ??= new AudioContext())
      this.pending = { opening, at: time().elapsed() }
      if (context.state === 'suspended')
        void context.resume().then(
          () => {
            if (this.context === context) this.sound()
          },
          () => {
            if (this.context === context) this.close()
          }
        )
      if (!this.destination) {
        this.destination = context.createMediaStreamDestination()
        this.disconnect = playVoice(this.devices, new Audio(), this.destination.stream, {
          playing: () => {
            this.playing = true
            this.sound()
          },
          detached: () => {
            this.playing = false
          },
          failed: () => this.close(),
        })
      }
      this.sound()
    } catch {
      this.close()
    }
  }

  private sound() {
    const { context, destination, pending } = this
    if (!context || context.state !== 'running' || !destination || !this.playing || !pending) return
    this.pending = null
    // Opening the output can take longer than a brief press. Only sound the latest
    // transition, and never play stale feedback on reconnect.
    if (time().elapsed() - pending.at > 250) return
    try {
      const osc = context.createOscillator()
      const gain = context.createGain()
      const at = context.currentTime
      osc.frequency.value = pending.opening ? 880 : 660
      gain.gain.setValueAtTime(0.08, at)
      gain.gain.exponentialRampToValueAtTime(0.0001, at + 0.06)
      osc.connect(gain).connect(destination)
      osc.onended = () => {
        osc.disconnect()
        gain.disconnect()
      }
      osc.start(at)
      osc.stop(at + 0.07)
    } catch {
      this.close()
    }
  }

  close() {
    this.pending = null
    this.playing = false
    this.disconnect?.()
    this.disconnect = null
    for (const track of this.destination?.stream.getTracks() ?? []) track.stop()
    this.destination = null
    if (this.context && this.context.state !== 'closed') void this.context.close().catch(() => {})
    this.context = null
  }
}
