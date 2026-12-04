import { create } from 'zustand'
import { captureFor, type Mic, type MicLevel, type MicSettings } from './mic'
import { mediaError } from './rules'

// A test of this device's microphone with its voice input setting: what it would send is
// measured and played back to the person testing. One test at a time.

export interface MicTestState {
  running: boolean
  // What the gate hears; null before the first reading and where the device has no meter.
  level: MicLevel | null
  error: string | null
}

const IDLE: MicTestState = { running: false, level: null, error: null }

export const useMicTest = create<MicTestState>(() => IDLE)

let stop: (() => void) | null = null
let attempt = 0

export function stopMicTest() {
  attempt += 1
  stop?.()
  stop = null
  useMicTest.setState(IDLE)
}

// Captures the microphone as the setting has it (its noise suppression and its gate), measures
// it and plays the result. A start while one runs begins again.
export async function startMicTest(from: MicSettings) {
  stopMicTest()
  const mine = attempt
  useMicTest.setState({ running: true, level: null, error: null })
  let mic: Mic
  try {
    mic = await captureFor(from, true, level => {
      if (mine === attempt && level) useMicTest.setState({ level })
    })
  } catch (e) {
    if (mine === attempt)
      useMicTest.setState({ ...IDLE, error: mediaError(e, 'microphone', 'test it').message })
    return
  }
  if (mine !== attempt) return mic.stop()
  const player = new Audio()
  player.srcObject = mic.stream
  void player.play().catch(() => {})
  stop = () => {
    player.pause()
    player.srcObject = null
    mic.stop()
  }
}

const FLOOR_DB = -70

// Where a loudness sits on the meter, 0 (silence) to 1 (full scale), in equal decibel steps.
export const meterAt = (rms: number): number => {
  if (!(rms > 0)) return 0
  const db = 20 * Math.log10(rms)
  return Math.min(1, Math.max(0, (db - FLOOR_DB) / -FLOOR_DB))
}
