import { afterEach, describe, expect, test } from 'bun:test'
import { GATE } from '../../../public/worklets/mic_gate.js'
import {
  deviceMic,
  gateConfig,
  micConstraints,
  MIC_START_MS,
  RAW_MIC,
  useNoiseState,
  type MicSettings,
} from '../mic'
import { meterAt } from '../mic_test'
import { testClock } from './helpers/test_clock'
import { DEFAULT_VOICE_INPUT, type Sensitivity, type VoiceInput } from '../voice_input'

const withSensitivity = (sensitivity: Sensitivity, mode: VoiceInput['mode'] = 'activity') => ({
  ...DEFAULT_VOICE_INPUT,
  mode,
  sensitivity,
})

const settings = (input: VoiceInput): MicSettings => ({
  settings: () => input,
  subscribe: () => () => {},
})

// A microphone that counts its captures and stops, and keeps what each was asked for.
const fakeMic = () => {
  const made: { stopped: boolean; asked: unknown }[] = []
  const getUserMedia = (asked: unknown) => {
    const track = { stopped: false, asked, stop: () => void (track.stopped = true) }
    made.push(track)
    return Promise.resolve({ getTracks: () => [track] })
  }
  return { made, nav: { mediaDevices: { getUserMedia } } }
}

const g = globalThis as unknown as Record<string, unknown>
const before = {
  navigator: g.navigator,
  AudioContext: g.AudioContext,
  AudioWorkletNode: g.AudioWorkletNode,
}
afterEach(() => void Object.assign(g, before))

describe('what the setting asks of the gate', () => {
  test('nothing while sensitivity is off or the mode is push to talk', () => {
    expect(gateConfig(DEFAULT_VOICE_INPUT).apply).toBe(false)
    expect(gateConfig(withSensitivity({ mode: 'auto', level: 50 }, 'ptt')).apply).toBe(false)
  })

  test('an automatic threshold, or the one of the slider', () => {
    expect(gateConfig(withSensitivity({ mode: 'auto', level: 50 }))).toEqual({
      apply: true,
      auto: true,
      threshold: GATE.defaultRms,
    })
    const manual = gateConfig(withSensitivity({ mode: 'manual', level: 100 }))
    expect([manual.apply, manual.auto, manual.threshold]).toEqual([true, false, GATE.maxRms])
  })
})

describe('what the browser is asked for', () => {
  test('its own noise suppression, unless a model does it or the choice is none', () => {
    expect(micConstraints('browser')).toBe(true)
    for (const choice of ['rnnoise', 'speex', 'gtcrn', 'off'] as const)
      expect(micConstraints(choice)).toEqual({ noiseSuppression: false })
  })
})

describe("a call's microphone", () => {
  test('the chosen input survives a noise model fallback', async () => {
    const { made, nav } = fakeMic()
    g.navigator = nav
    g.AudioContext = undefined
    const mic = await deviceMic(settings({ ...DEFAULT_VOICE_INPUT, noise: 'speex' })).capture('usb')
    expect(made.map(t => t.asked)).toEqual([
      { audio: { noiseSuppression: false, deviceId: { exact: 'usb' } } },
      { audio: { deviceId: { exact: 'usb' } } },
    ])
    mic.stop()
    expect(made.every(t => t.stopped)).toBe(true)
    useNoiseState.setState({ failed: [] })
  })

  test('a model that cannot start here gives way to the browser, and the choice shows as failed', async () => {
    const { made, nav } = fakeMic()
    g.navigator = nav
    g.AudioContext = undefined
    useNoiseState.setState({ failed: [] })
    const mic = await deviceMic(settings({ ...DEFAULT_VOICE_INPUT, noise: 'rnnoise' })).capture()
    expect(made.map(t => t.asked)).toEqual([
      { audio: { noiseSuppression: false } },
      { audio: true },
    ])
    expect(made.map(t => t.stopped)).toEqual([true, false])
    expect(mic.stream.getTracks()[0] === (made[1] as unknown)).toBe(true)
    expect(useNoiseState.getState().failed).toEqual(['rnnoise'])
    useNoiseState.setState({ failed: [] })
  })

  test('no suppression at all is the capture itself, asked without it', async () => {
    const { made, nav } = fakeMic()
    g.navigator = nav
    const mic = await deviceMic(settings({ ...DEFAULT_VOICE_INPUT, noise: 'off' })).capture()
    expect(made.map(t => t.asked)).toEqual([{ audio: { noiseSuppression: false } }])
    expect(mic.stream.getTracks()[0] === (made[0] as unknown)).toBe(true)
  })

  test('is the capture itself while sensitivity is off, and stopping it ends the capture', async () => {
    const { made, nav } = fakeMic()
    g.navigator = nav
    for (const source of [RAW_MIC, deviceMic(settings(DEFAULT_VOICE_INPUT))]) {
      const mic = await source.capture()
      expect(mic.stream.getTracks()).toHaveLength(1)
      mic.stop()
    }
    expect(made.map(t => t.stopped)).toEqual([true, true])
  })

  test('is the capture itself where the device has no audio worklets', async () => {
    const { made, nav } = fakeMic()
    g.navigator = nav
    g.AudioContext = undefined
    const mic = await deviceMic(settings(withSensitivity({ mode: 'auto', level: 50 }))).capture()
    expect(mic.stream.getTracks()[0] === (made[0] as unknown)).toBe(true)
    expect(made[0].stopped).toBe(false)
  })

  test("a refused capture is the caller's to explain", async () => {
    const refused = Object.assign(new Error('no'), { name: 'NotAllowedError' })
    g.navigator = { mediaDevices: { getUserMedia: () => Promise.reject(refused) } }
    const failed = await deviceMic(settings(DEFAULT_VOICE_INPUT))
      .capture()
      .then(
        () => null,
        (e: unknown) => e
      )
    expect(failed).toBe(refused)
  })
})

describe('microphone startup', () => {
  function suspended() {
    const { made, nav } = fakeMic()
    let closed = 0
    let resuming!: () => void
    const started = new Promise<void>(resolve => {
      resuming = resolve
    })
    g.navigator = nav
    g.AudioWorkletNode = class {}
    g.AudioContext = class {
      state = 'suspended'
      audioWorklet = { addModule: async () => {} }
      resume() {
        resuming()
        return new Promise<void>(() => {})
      }
      async close() {
        closed++
      }
    }
    const source = deviceMic(settings(withSensitivity({ mode: 'auto', level: 50 })))
    return { made, source, started, closed: () => closed }
  }

  test('a suspended context falls back to the requested microphone and releases its timer', async () => {
    const clock = testClock()
    const { made, source, started, closed } = suspended()
    const opening = source.capture('desk')
    await started
    expect(clock.pending).toBe(1)
    clock.advance(MIC_START_MS)
    const mic = await opening
    expect(made).toHaveLength(1)
    expect(made[0].asked).toEqual({ audio: { deviceId: { exact: 'desk' } } })
    expect(made[0].stopped).toBe(false)
    expect(closed()).toBe(1)
    expect(clock.pending).toBe(0)
    mic.stop()
    expect(made[0].stopped).toBe(true)
  })

  test('leaving during startup closes the context and never retries the capture', async () => {
    const clock = testClock()
    const { made, source, started, closed } = suspended()
    const controller = new AbortController()
    const opening = source.capture('desk', controller.signal).then(
      () => true,
      () => false
    )
    await started
    expect(clock.pending).toBe(1)
    controller.abort()
    expect(await opening).toBe(false)
    expect(closed()).toBe(1)
    expect(made).toHaveLength(1)
    expect(made[0].stopped).toBe(true)
    expect(clock.pending).toBe(0)
  })
})

describe('the meter', () => {
  test('runs in equal decibel steps from silence to full scale', () => {
    expect(meterAt(0)).toBe(0)
    expect(meterAt(Number.NaN)).toBe(0)
    expect(meterAt(1)).toBe(1)
    expect(meterAt(5)).toBe(1)
    expect(Math.abs(meterAt(0.01) - 30 / 70)).toBeLessThan(1e-9)
    expect(meterAt(0.0001)).toBe(0)
  })
})
