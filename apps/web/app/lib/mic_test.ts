import { create } from 'zustand'
import { gated, type Mic, type MicLevel, type MicSettings } from './mic'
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

// Captures the microphone, passes it through the gate as the setting has it, and plays the
// result. A start while one runs begins again.
export async function startMicTest(from: MicSettings) {
  stopMicTest()
  const mine = attempt
  useMicTest.setState({ running: true, level: null, error: null })
  let mic: Mic
  try {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: true })
    mic = {
      stream,
      stop: () => {
        for (const track of stream.getTracks()) track.stop()
      },
    }
  } catch (e) {
    if (mine === attempt)
      useMicTest.setState({ ...IDLE, error: mediaError(e, 'microphone', 'test it').message })
    return
  }
  const through = await gated(mic, from, level => {
    if (mine === attempt && level) useMicTest.setState({ level })
  }).catch(() => null)
  const heard = through ?? mic
  if (mine !== attempt) return heard.stop()
  const player = new Audio()
  player.srcObject = heard.stream
  void player.play().catch(() => {})
  stop = () => {
    player.pause()
    player.srcObject = null
    heard.stop()
  }
}

const FLOOR_DB = -70

// Where a loudness sits on the meter, 0 (silence) to 1 (full scale), in equal decibel steps.
export const meterAt = (rms: number): number => {
  if (!(rms > 0)) return 0
  const db = 20 * Math.log10(rms)
  return Math.min(1, Math.max(0, (db - FLOOR_DB) / -FLOOR_DB))
}
