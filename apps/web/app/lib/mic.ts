import { create } from 'zustand'
import { thresholdOf } from '../../public/worklets/mic_gate.js'
import { appAsset, type AppAsset } from './api/public'
import { getBasePath } from './basePath'
import type { Cancel } from './clock'
import { micGate } from './mic_gate'
import { mediaHardware } from './platform/media_devices'
import type { VoiceDevices } from './voice_devices'
import { time } from './platform/time'
import { noiseModel, type NoiseChoice, type NoiseModel, type VoiceInput } from './voice_input'

// The microphone of a call. As captured, or through an audio graph on the way to the call: a
// noise suppression model that runs on this device, then the input sensitivity gate. Both are
// audio worklets the instance serves.

export interface Mic {
  input?: MediaStreamTrack
  stream: MediaStream
  // Ends the capture and whatever stands between it and the call.
  stop(): void
}

// Where a call gets its microphone.
export interface MicSource {
  devices?: () => VoiceDevices
  capture(id?: string, signal?: AbortSignal): Promise<Mic>
}

// What the browser is asked for: its own noise suppression, unless a model takes its place or
// the choice is none. Echo cancellation and gain control stay as the browser has them.
export const micConstraints = (noise: NoiseChoice): true | MediaTrackConstraints =>
  noise === 'browser' ? true : { noiseSuppression: false }

const capture = async (noise: NoiseChoice = 'browser', id = '', signal?: AbortSignal): Promise<Mic> => {
  signal?.throwIfAborted()
  const audio = micConstraints(noise)
  const stream = await mediaHardware.capture({
    audio: id ? { ...(audio === true ? {} : audio), deviceId: { exact: id } } : audio,
  })
  const tracks = stream.getTracks()
  const stop = () => {
    for (const track of tracks) track.stop()
  }
  if (signal?.aborted) {
    stop()
    signal.throwIfAborted()
  }
  return { stream, stop, input: tracks.find(t => t.kind === 'audio') }
}

// The microphone as captured, for calls outside a device's settings (tests).
export const RAW_MIC: MicSource = { capture: (id, signal) => capture('browser', id, signal) }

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

// The noise models that did not start on this device since the app loaded.
export const useNoiseState = create<{ failed: readonly NoiseModel[] }>(() => ({ failed: [] }))

// Whether this device can run a noise model at all.
export const noiseSupported = () =>
  typeof AudioWorkletNode === 'function' && typeof WebAssembly === 'object'

// The device's voice input setting, as a call's microphone follows it.
export interface MicSettings {
  settings(): VoiceInput
  subscribe(changed: () => void): Cancel
}

const GATE_URL = () => `${getBasePath()}/worklets/mic_gate.js`
// The models run at this rate.
const MODEL_RATE = 48_000

const NOISE_NODE: Record<NoiseModel, string> = {
  rnnoise: '@sapphi-red/web-noise-suppressor/rnnoise',
  speex: '@sapphi-red/web-noise-suppressor/speex',
  gtcrn: '@sapphi-red/web-noise-suppressor/gtcrn',
}

// A module that validates only where WebAssembly has SIMD.
const SIMD_PROBE = new Uint8Array([
  0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0, 10, 10, 1, 8, 0, 65, 0, 253, 15,
  253, 98, 11,
])

const moduleOf = (model: NoiseModel): AppAsset =>
  model === 'rnnoise' && WebAssembly.validate(SIMD_PROBE) ? 'rnnoiseSimd' : model

// The node of `model` in `context`: its worklet and its module, both from this instance.
async function suppressor(context: AudioContext, model: NoiseModel, signal: AbortSignal) {
  if (context.sampleRate !== MODEL_RATE) throw new Error('The models run at 48 kHz')
  const [response] = await Promise.all([
    appAsset(moduleOf(model), signal).send(),
    context.audioWorklet.addModule(`${getBasePath()}/noise/${model}.js`),
  ])
  if (!response.ok) throw new Error('The model is not served here')
  const wasmBinary = await response.arrayBuffer()
  signal.throwIfAborted()
  await WebAssembly.compile(wasmBinary)
  signal.throwIfAborted()
  return new AudioWorkletNode(context, NOISE_NODE[model], {
    numberOfInputs: 1,
    numberOfOutputs: 1,
    outputChannelCount: [1],
    channelCount: 1,
    channelCountMode: 'explicit',
    processorOptions: { maxChannels: 1, wasmBinary },
  })
}

const peak = (tap: AnalyserNode) => {
  const samples = new Float32Array(tap.fftSize)
  tap.getFloatTimeDomainData(samples)
  return samples.reduce((top, sample) => Math.max(top, Math.abs(sample)), 0)
}

// How long a model may give nothing but silence for a microphone that is not silent, looked at
// twice, before the audio goes around it.
const STUCK_MS = 1500

const audioContext = (): AudioContext | null => {
  if (typeof AudioContext !== 'function' || typeof AudioWorkletNode !== 'function') return null
  try {
    return new AudioContext({ latencyHint: 'interactive', sampleRate: MODEL_RATE })
  } catch {
    return new AudioContext({ latencyHint: 'interactive' })
  }
}

// An AudioContext can stay suspended until another gesture, and a worklet or
// model may never load. These optional steps must not hold up joining a call.
export const MIC_START_MS = 5000

function noteFailure(model: NoiseModel) {
  useNoiseState.setState(s => ({
    failed: s.failed.includes(model) ? s.failed : [...s.failed, model],
  }))
}

const close = (context: AudioContext) => {
  if (context.state !== 'closed') void context.close().catch(() => {})
}

// A graph owns the capture only after all its nodes have been connected.
// On failure the caller still owns the original microphone.
export async function processed(
  mic: Mic,
  from: MicSettings,
  onLevel: (level: MicLevel | null) => void,
  signal?: AbortSignal
): Promise<{ mic: Mic; model: boolean } | null> {
  const context = audioContext()
  if (!context) return null
  const start = new AbortController()
  const abort = () => start.abort()
  const cancel = time().after(MIC_START_MS, abort)
  const stopped = new Promise<null>(resolve => {
    start.signal.addEventListener('abort', () => resolve(null), { once: true })
  })
  signal?.addEventListener('abort', abort, { once: true })
  const wanted = noiseModel(from.settings().noise)
  const prepare = async () => {
    await context.audioWorklet.addModule(GATE_URL())
    start.signal.throwIfAborted()
    if (context.state !== 'running') await context.resume()
    start.signal.throwIfAborted()
    if (context.state !== 'running') return null
    const model = wanted ? await suppressor(context, wanted, start.signal) : null
    return { model }
  }
  let connected = false
  try {
    if (signal?.aborted) return null
    const ready = await Promise.race([prepare(), stopped])
    if (!ready || start.signal.aborted) return null
    const graph = wire(context, mic, from, onLevel, wanted, ready.model)
    connected = true
    return { mic: graph, model: ready.model !== null }
  } finally {
    cancel()
    signal?.removeEventListener('abort', abort)
    if (!connected) {
      abort()
      close(context)
    }
  }
}

function wire(
  context: AudioContext,
  mic: Mic,
  from: MicSettings,
  onLevel: (level: MicLevel | null) => void,
  wanted: NoiseModel | null,
  model: AudioWorkletNode | null
): Mic {
  const source = context.createMediaStreamSource(mic.stream)
  const gate = new AudioWorkletNode(context, 'rchat-mic-gate', {
    numberOfInputs: 1,
    numberOfOutputs: 1,
    outputChannelCount: [1],
    channelCount: 1,
    channelCountMode: 'explicit',
    processorOptions: gateConfig(from.settings()),
  })
  let monitor: (() => void) | null = null
  let watch: Cancel | null = null
  if (model) {
    const [before, after] = [context.createAnalyser(), context.createAnalyser()]
    source.connect(before)
    source.connect(model).connect(gate)
    model.connect(after)
    let silent = 0
    const look = () => {
      silent = peak(before) > 1e-4 && peak(after) === 0 ? silent + 1 : 0
      if (silent < 2) {
        watch = silent ? time().after(STUCK_MS, look) : null
        return
      }
      // The model gives nothing: the audio goes around it, and the choice shows as failed.
      watch = null
      source.disconnect(model)
      model.disconnect()
      source.connect(gate)
      if (wanted) noteFailure(wanted)
    }
    monitor = look
  } else source.connect(gate)
  const out = context.createMediaStreamDestination()
  const generated = out.stream.getTracks()
  let off: Cancel
  try {
    gate.connect(out)
    off = from.subscribe(() =>
      gate.port.postMessage({ type: 'config', ...gateConfig(from.settings()) })
    )
  } catch (error) {
    for (const track of generated) track.stop()
    throw error
  }
  if (monitor) watch = time().after(STUCK_MS, monitor)
  gate.port.onmessage = ({ data }: MessageEvent<MicLevel & { type: string }>) => {
    if (data.type === 'level')
      onLevel({ rms: data.rms, threshold: data.threshold, open: data.open })
  }
  let stopped = false
  return {
    input: mic.input,
    stream: out.stream,
    stop: () => {
      if (stopped) return
      stopped = true
      mic.stop()
      for (const track of generated) track.stop()
      off()
      watch?.()
      gate.port.onmessage = null
      gate.port.postMessage({ type: 'stop' })
      model?.port.postMessage('destroy')
      source.disconnect()
      model?.disconnect()
      gate.disconnect()
      close(context)
      onLevel(null)
    },
  }
}

async function build(
  mic: Mic,
  from: MicSettings,
  onLevel: (level: MicLevel | null) => void,
  signal?: AbortSignal
) {
  const result = await processed(mic, from, onLevel, signal).catch(() => null)
  if (signal?.aborted) {
    ;(result?.mic ?? mic).stop()
    signal.throwIfAborted()
  }
  return result
}

// The microphone as the device's setting has it now. A call sends the capture itself when
// neither a model nor the gate is asked for; `always` builds the graph anyway, for a meter. A
// model that does not start gives way to the browser's own suppression.
export async function captureFor(
  from: MicSettings,
  always: boolean,
  onLevel: (level: MicLevel | null) => void,
  id = '',
  signal?: AbortSignal
): Promise<Mic> {
  const input = from.settings()
  const model = noiseModel(input.noise)
  const graph = always || model !== null || gateConfig(input).apply
  const mic = await capture(input.noise, id, signal)
  if (!graph) return mic
  const built = await build(mic, from, onLevel, signal)
  if (model === null || built?.model) return built?.mic ?? mic
  noteFailure(model)
  mic.stop()
  const plain = await capture('browser', id, signal)
  if (!always && !gateConfig(input).apply) return plain
  const browser: MicSettings = {
    settings: () => ({ ...from.settings(), noise: 'browser' }),
    subscribe: changed => from.subscribe(changed),
  }
  const again = await build(plain, browser, onLevel, signal)
  return again?.mic ?? plain
}

// The microphone of this device's calls. What a call started with stays for the call, except
// the gate: once it is there it follows the setting while the call runs.
export function deviceMic(from: MicSettings): MicSource
export function deviceMic(from: MicSettings, devices: () => VoiceDevices): Required<MicSource>
export function deviceMic(from: MicSettings, devices?: () => VoiceDevices): MicSource {
  return {
    devices,
    capture: (id, signal) =>
      captureFor(from, false, level => useMicLevel.setState({ level }), id, signal),
  }
}
