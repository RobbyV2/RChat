import { create } from 'zustand'
import { thresholdOf } from '../../public/worklets/mic_gate.js'
import { getBasePath } from './basePath'
import type { Cancel } from './clock'
import { micGate } from './mic_gate'
import type { VoiceInput } from './voice_input'

// The microphone of a call. With input sensitivity on, its audio passes a gate (an audio
// worklet) before it is sent; otherwise the call sends what the device captures.

export interface Mic {
  stream: MediaStream
  // Ends the capture and whatever stands between it and the call.
  stop(): void
}

// Where a call gets its microphone.
export interface MicSource {
  capture(): Promise<Mic>
}

const capture = async (): Promise<Mic> => {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: true })
  return {
    stream,
    stop: () => {
      for (const track of stream.getTracks()) track.stop()
    },
  }
}

// The microphone as captured, for calls outside a device's settings (tests).
export const RAW_MIC: MicSource = { capture }

// What the device's voice input setting asks of the gate.
export const gateConfig = (input: VoiceInput) => ({
  apply: input.mode === 'activity' && input.sensitivity.mode !== 'off',
  auto: input.sensitivity.mode === 'auto',
  threshold: thresholdOf(input.sensitivity.level),
})

// What the gate hears: the loudness (RMS), the threshold it holds it against, and whether it
// lets the audio through.
export interface MicLevel {
  rms: number
  threshold: number
  open: boolean
}

// The level of the microphone that last passed a gate on this device; null while none does.
export const useMicLevel = create<{ level: MicLevel | null }>(() => ({ level: null }))

// The device's voice input setting, as a call's microphone follows it.
export interface MicSettings {
  settings(): VoiceInput
  subscribe(changed: () => void): Cancel
}

const GATE_URL = () => `${getBasePath()}/worklets/mic_gate.js`

// Puts the gate between `mic` and the call. Null where the browser has no audio worklets or
// the audio graph does not start: the call then sends the microphone as it is.
export async function gated(
  mic: Mic,
  from: MicSettings,
  onLevel: (level: MicLevel | null) => void
): Promise<Mic | null> {
  const Context = typeof AudioContext === 'function' ? AudioContext : null
  if (!Context || typeof AudioWorkletNode !== 'function') return null
  const context = new Context({ latencyHint: 'interactive' })
  try {
    await context.audioWorklet.addModule(GATE_URL())
    if (context.state !== 'running') await context.resume()
  } catch {
    void context.close()
    return null
  }
  if (context.state !== 'running') {
    void context.close()
    return null
  }
  const source = context.createMediaStreamSource(mic.stream)
  const gate = new AudioWorkletNode(context, 'rchat-mic-gate', {
    numberOfInputs: 1,
    numberOfOutputs: 1,
    outputChannelCount: [1],
    channelCount: 1,
    channelCountMode: 'explicit',
    processorOptions: gateConfig(from.settings()),
  })
  const out = context.createMediaStreamDestination()
  source.connect(gate).connect(out)
  gate.port.onmessage = ({ data }: MessageEvent<MicLevel & { type: string }>) => {
    if (data.type === 'level')
      onLevel({ rms: data.rms, threshold: data.threshold, open: data.open })
  }
  const off = from.subscribe(() =>
    gate.port.postMessage({ type: 'config', ...gateConfig(from.settings()) })
  )
  return {
    stream: out.stream,
    stop: () => {
      off()
      gate.port.postMessage({ type: 'stop' })
      gate.port.onmessage = null
      source.disconnect()
      gate.disconnect()
      for (const track of out.stream.getTracks()) track.stop()
      mic.stop()
      void context.close()
      onLevel(null)
    },
  }
}

// The microphone of this device's calls: gated when the setting asks for it as the call starts.
// A gate that is there follows the setting while the call runs; one that was not asked for at
// the start comes with the next call.
export const deviceMic = (from: MicSettings): MicSource => ({
  capture: async () => {
    const mic = await capture()
    if (!gateConfig(from.settings()).apply) return mic
    const through = await gated(mic, from, level => useMicLevel.setState({ level })).catch(
      () => null
    )
    return through ?? mic
  },
})

// The microphone source of every call on this device.
export const micSource: MicSource = deviceMic(micGate)
