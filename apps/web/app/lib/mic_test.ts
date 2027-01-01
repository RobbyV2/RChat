import { create } from 'zustand'
import { captureFor, type Mic, type MicLevel, type MicSettings } from './mic'
import type { VoiceDevices } from './voice_devices'
import { playVoice } from './voice_output'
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
export async function startMicTest(from: MicSettings, devices: VoiceDevices) {
  stopMicTest()
  const mine = attempt
  const controller = new AbortController()
  devices.survey.refresh()
  const listen = devices.state.subscribe((next, prev) => {
    if (next.selected.audioinput === prev.selected.audioinput) return
    // The store visits newly added listeners during the same dispatch.
    queueMicrotask(() => {
      if (mine === attempt) void startMicTest(from, devices)
    })
  })
  const cancel = () => {
    listen()
    controller.abort()
  }
  stop = cancel
  useMicTest.setState({ running: true, level: null, error: null })
  const fail = (error: string) => {
    if (mine !== attempt) return
    stopMicTest()
    useMicTest.setState({ error })
  }
  let mic: Mic
  try {
    mic = await captureFor(
      from,
      true,
      level => {
        if (mine === attempt && level) useMicTest.setState({ level })
      },
      devices.current('audioinput'),
      controller.signal
    )
  } catch (e) {
    fail(mediaError(e, 'microphone', 'test it', !!devices.current('audioinput')).message)
    return
  }
  if (mine !== attempt) return mic.stop()
  devices.survey.refresh()
  const lost = () => fail('Microphone disconnected. Choose a microphone and try again.')
  const failed = () => fail('Couldn’t play the test. Check your speakers and try again.')
  let disconnect: (() => void) | undefined
  stop = () => {
    cancel()
    disconnect?.()
    mic.input?.removeEventListener?.('ended', lost)
    mic.stop()
  }
  if (mic.input?.readyState === 'ended') return lost()
  mic.input?.addEventListener?.('ended', lost)
  try {
    disconnect = playVoice(devices, new Audio(), mic.stream, { failed })
  } catch {
    failed()
  }
}

const FLOOR_DB = -70

// Where a loudness sits on the meter, 0 (silence) to 1 (full scale), in equal decibel steps.
export const meterAt = (rms: number): number => {
  if (!(rms > 0)) return 0
  const db = 20 * Math.log10(rms)
  return Math.min(1, Math.max(0, (db - FLOOR_DB) / -FLOOR_DB))
}
