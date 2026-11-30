// What the keys bound to voice actions do while the page has the focus.

import { micGate, type MicGate } from './mic_gate'
import {
  VOICE_INPUT,
  pressStarts,
  releaseEnds,
  typingKey,
  type Bind,
  type KeyPress,
  type VoiceInput,
} from './voice_input'

const sourceOf = (bind: Bind) => JSON.stringify(bind)

// Feeds a key going down or up to the gate. `typing`: a text field has the focus, so keys that
// type stay typing. True when a bound key was taken.
export const voiceKey = (
  gate: MicGate,
  type: 'down' | 'up',
  e: KeyPress,
  typing: boolean
): boolean => {
  const input = gate.settings()
  if (input.mode !== 'ptt') return false
  let taken = false
  for (const bind of input.binds.talk) {
    if (type === 'down') {
      if (!pressStarts(bind, e) || (typing && typingKey(bind))) continue
      gate.press('talk', sourceOf(bind))
      taken = true
    } else if (releaseEnds(bind, e.code) && gate.holding('talk')) {
      gate.release('talk', sourceOf(bind))
      taken = true
    }
  }
  return taken
}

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

let tones: AudioContext | null = null

// A short tone as push to talk opens (higher) and closes.
export const pttTone = (opening: boolean) => {
  try {
    tones ??= new AudioContext()
    const osc = tones.createOscillator()
    const gain = tones.createGain()
    const at = tones.currentTime
    osc.frequency.value = opening ? 880 : 660
    gain.gain.setValueAtTime(0.08, at)
    gain.gain.exponentialRampToValueAtTime(0.0001, at + 0.06)
    osc.connect(gain).connect(tones.destination)
    osc.start(at)
    osc.stop(at + 0.07)
  } catch {
    tones = null
  }
}
