import { afterEach, expect, test } from 'bun:test'
import { startMicTest, stopMicTest, useMicTest } from '../mic_test'
import { VoiceDevices } from '../voice_devices'
import { DEFAULT_VOICE_INPUT } from '../voice_input'
import { drain } from './fixtures'
import { testClock } from './helpers/test_clock'

const globals = globalThis as unknown as Record<string, unknown>
const before = {
  navigator: globals.navigator,
  Audio: globals.Audio,
  AudioContext: globals.AudioContext,
}
afterEach(() => {
  stopMicTest()
  Object.assign(globals, before)
})

async function setup() {
  const clock = testClock()
  const devices = new VoiceDevices(null)
  const requested: unknown[] = []
  const stopped: number[] = []
  const playing = new Set<number>()
  const getUserMedia = async (constraints: unknown) => {
    const id = requested.push(constraints)
    // Bound repeated captures even if a listener restarts inside the same device change.
    if (id > 3) stopMicTest()
    const track = { kind: 'audio', stop: () => stopped.push(id) }
    return { id, getTracks: () => [track] }
  }
  globals.navigator = { mediaDevices: { getUserMedia, enumerateDevices: async () => [] } }
  globals.AudioContext = undefined
  globals.Audio = class {
    srcObject: { id: number } | null = null
    async play() {
      if (this.srcObject) playing.add(this.srcObject.id)
    }
    pause() {
      if (this.srcObject) playing.delete(this.srcObject.id)
    }
  }
  await startMicTest({ settings: () => DEFAULT_VOICE_INPUT, subscribe: () => () => {} }, devices)
  return { clock, devices, requested, stopped, playing }
}

test('a microphone test switches capture once per new input and releases the old track', async () => {
  const { devices, requested, stopped, playing, clock } = await setup()
  expect([...playing]).toEqual([1])
  expect(await devices.choose('audioinput', 'desk')).toBe(true)
  await drain()
  expect(requested).toEqual([{ audio: true }, { audio: { deviceId: { exact: 'desk' } } }])
  expect(stopped).toEqual([1])
  expect([...playing]).toEqual([2])
  await devices.choose('audioinput', 'desk')
  await devices.choose('videoinput', 'front')
  await drain()
  expect(requested).toHaveLength(2)
  expect(useMicTest.getState().running).toBe(true)
  stopMicTest()
  expect(stopped).toEqual([1, 2])
  expect(playing.size).toBe(0)
  expect(clock.pending).toBe(0)
})

test('closing a microphone test during a device change prevents any new capture', async () => {
  const { devices, requested, stopped, playing, clock } = await setup()
  const selected = devices.choose('audioinput', 'desk')
  stopMicTest()
  expect(await selected).toBe(true)
  await drain()
  expect(requested).toHaveLength(1)
  expect(stopped).toEqual([1])
  expect(playing.size).toBe(0)
  expect(useMicTest.getState().running).toBe(false)
  expect(clock.pending).toBe(0)
})

test('rapid microphone changes capture only the final choice', async () => {
  const { devices, requested, stopped, playing } = await setup()
  await Promise.all([devices.choose('audioinput', 'desk'), devices.choose('audioinput', 'headset')])
  await drain()
  expect(requested).toEqual([{ audio: true }, { audio: { deviceId: { exact: 'headset' } } }])
  expect(stopped).toEqual([1])
  expect([...playing]).toEqual([2])
})
