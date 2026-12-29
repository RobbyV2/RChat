import { afterEach, expect, test } from 'bun:test'
import { CallPlayer } from '../call_samples'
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
  const sounds: string[] = []
  const players = new Set<object>()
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
  globals.Audio = class {
    srcObject = null
    src = ''
    pause() {
      players.delete(this)
    }
    removeAttribute() {
      this.src = ''
    }
    async play() {
      if (this.src) sounds.push(this.src)
      players.add(this)
    }
  }
  globals.AudioContext = class {
    state = 'running'
    currentTime = 0
    async close() {}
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
    sounds,
    players,
    waiting,
    routed,
    devices: new VoiceDevices(null, survey),
    stopped: () => stopped,
  }
}

test('talk feedback waits for the selected sink and skips stale button presses', async () => {
  const { clock, sounds: played, waiting, routed, players, devices } = setup()
  await devices.choose('audiooutput', 'desk')
  const sounds = new TalkSounds(devices)
  const on = '/sounds/call/talk-on.mp3'
  const off = '/sounds/call/talk-off.mp3'
  sounds.tone(true)
  sounds.tone(false)
  await drain()
  expect(played).toEqual([])
  waiting[0]()
  await drain()
  expect(played).toEqual([off])
  sounds.tone(true)
  expect(played).toEqual([off, on])
  await devices.choose('audiooutput', 'headphones')
  sounds.tone(false)
  await drain()
  clock.advance(500)
  waiting[1]()
  await drain()
  expect(routed).toEqual(['desk', 'headphones'])
  expect(played).toEqual([off, on])
  sounds.close()
  expect(players.size).toBe(0)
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

test('late speaker selection cannot replay an old mic or deafen change', async () => {
  const { clock, sounds, waiting, devices } = setup()
  await devices.choose('audiooutput', 'headphones')
  const player = new CallPlayer(devices)
  player.play('mute', 80)
  player.play('deafen', 80)
  await drain()
  clock.advance(251)
  waiting[0]()
  await drain()
  expect(sounds).toEqual([])
  expect(clock.pending).toBe(0)
})
