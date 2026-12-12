import { afterEach, expect, test } from 'bun:test'
import { DEVICE_TIMEOUT_MS, DeviceSurvey } from '../device_list'
import { startMicTest, stopMicTest, useMicTest } from '../mic_test'
import { mediaHardware } from '../platform/media_devices'
import { VoiceDevices } from '../voice_devices'
import { DEFAULT_VOICE_INPUT } from '../voice_input'
import { TalkSounds } from '../voice_keys'
import { drain } from './fixtures'
import { testClock } from './helpers/test_clock'

const globals = globalThis as unknown as Record<string, unknown>
const before = {
  navigator: globals.navigator,
  AudioContext: globals.AudioContext,
  Audio: globals.Audio,
  AudioWorkletNode: globals.AudioWorkletNode,
}

afterEach(() => {
  stopMicTest()
  Object.assign(globals, before)
})

function setup() {
  const clock = testClock()
  const tones: number[] = []
  const destinations: unknown[] = []
  const waiting: (() => void)[] = []
  const routed: string[] = []
  let stopped = false
  const stream = {
    getTracks: () => [
      {
        kind: 'audio',
        stop: () => {
          stopped = true
        },
      },
    ],
  }
  const destination = { stream }
  globals.Audio = class {
    srcObject = null
    pause() {}
    async play() {}
  }
  globals.AudioContext = class {
    state = 'running'
    currentTime = 0
    async close() {}
    createMediaStreamDestination() {
      return destination
    }
    createOscillator() {
      const frequency = { value: 0 }
      return {
        frequency,
        start: () => tones.push(frequency.value),
        stop() {},
        connect: (next: unknown) => next,
      }
    }
    createGain() {
      return {
        gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} },
        connect: (node: unknown) => destinations.push(node),
      }
    }
  }
  globals.AudioWorkletNode = undefined
  globals.navigator = { mediaDevices: { getUserMedia: async () => stream } }
  const survey = new DeviceSurvey(
    {
      ...mediaHardware,
      canRoute: () => true,
      watch: () => () => {},
      verifyOutput: async () => {},
      enumerate: async () => [],
      route: (_, id) => {
        routed.push(id)
        return new Promise<void>(resolve => waiting.push(resolve))
      },
    },
    clock
  )
  return {
    clock,
    tones,
    waiting,
    routed,
    destinations,
    destination,
    devices: new VoiceDevices(null, survey),
    stopped: () => stopped,
  }
}

test('talk feedback waits for the selected sink and skips stale button presses', async () => {
  const { clock, tones, waiting, routed, destinations, destination, devices, stopped } = setup()
  await devices.choose('audiooutput', 'desk')
  const sounds = new TalkSounds(devices)
  sounds.tone(true)
  sounds.tone(false)
  await drain()
  expect(tones).toEqual([])
  waiting[0]()
  await drain()
  expect(tones).toEqual([660])
  sounds.tone(true)
  expect(tones).toEqual([660, 880])
  await devices.choose('audiooutput', 'headphones')
  sounds.tone(false)
  await drain()
  clock.advance(500)
  waiting[1]()
  await drain()
  expect(routed).toEqual(['desk', 'headphones'])
  expect(tones).toEqual([660, 880])
  expect(destinations).toEqual([destination, destination])
  sounds.close()
  expect(stopped()).toBe(true)
  expect(clock.pending).toBe(0)
})

test('a failed speaker route releases the microphone test', async () => {
  const { devices, clock, stopped } = setup()
  await devices.choose('audiooutput', 'headphones')
  await startMicTest({ settings: () => DEFAULT_VOICE_INPUT, subscribe: () => () => {} }, devices)
  await drain()
  expect(useMicTest.getState().running).toBe(true)
  clock.advance(DEVICE_TIMEOUT_MS)
  expect(useMicTest.getState().running).toBe(false)
  expect(useMicTest.getState().error).toContain('speakers')
  expect(stopped()).toBe(true)
  expect(clock.pending).toBe(0)
})
