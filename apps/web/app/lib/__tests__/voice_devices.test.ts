import { afterEach, describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { DeviceSurvey } from '../device_list'
import { mediaHardware, type FoundDevice, type MediaHardware } from '../platform/media_devices'
import { VoiceDevices } from '../voice_devices'
import { playVoice } from '../voice_output'
import { drain, memoryStorage } from './fixtures'
import { testAccount } from './test_account'

afterEach(() => memoryStorage.clear())

function controls(over: Partial<MediaHardware> = {}) {
  const clock = new ManualTime()
  const survey = new DeviceSurvey(
    {
      ...mediaHardware,
      watch: () => () => {},
      canRoute: () => true,
      verifyOutput: async () => {},
      enumerate: async () => [],
      ...over,
    },
    clock
  )
  const devices = new VoiceDevices(null, survey)
  return { devices, clock, survey }
}

describe('device choices', () => {
  test('the same account on the same site reuses its choices, guests and other accounts do not', async () => {
    const a = testAccount('fern')
    await a.voiceDevices.choose('audioinput', 'desk')
    await a.voiceDevices.choose('videoinput', 'front')
    expect(a.mic.devices?.()).toBe(a.voiceDevices)
    expect(a.roomVoice.devices).toBe(a.voiceDevices)
    expect(testAccount('fern').voiceDevices.current('audioinput')).toBe('desk')
    expect(testAccount('fern').voiceDevices.current('videoinput')).toBe('front')
    expect(testAccount('pine').voiceDevices.current('audioinput')).toBe('')
    expect(testAccount('fern', 'https://other.test').voiceDevices.current('audioinput')).toBe('')
    a.store.setState({ me: null })
    expect(a.voiceDevices.current('audioinput')).toBe('')
    await a.voiceDevices.choose('audioinput', 'guest')
    expect(testAccount('fern').voiceDevices.current('audioinput')).toBe('desk')
    expect(new VoiceDevices(null).current('audioinput')).toBe('')
  })

  test('malformed, future and oversized choices cannot reach a capture', async () => {
    let key = ''
    const conn = {
      origin: 'https://instance.test',
      scoped(name: string) {
        key = name
        return name
      },
    }
    const owner = { conn, user: 'fern' }
    await new VoiceDevices(owner).choose('audioinput', 'desk')
    expect(new VoiceDevices(owner).current('audioinput')).toBe('desk')
    expect(key).not.toBe('')
    for (const raw of [
      '{',
      '{"v":8,"audioinput":"desk","audiooutput":"","videoinput":""}',
      JSON.stringify({ v: 1, audioinput: 'x'.repeat(513), audiooutput: '', videoinput: '' }),
    ]) {
      memoryStorage.setItem(key, raw)
      expect(new VoiceDevices(owner).current('audioinput')).toBe('')
    }
  })

  test('a failed, superseded or closed switch cannot overwrite a working choice', async () => {
    const { devices, clock } = controls()
    const grants: ((accepted: boolean) => void)[] = []
    const close = devices.attach({
      async change(_, id) {
        if (id === 'busy') throw new Error('busy')
        return new Promise<boolean>(done => grants.push(done))
      },
    })
    const stale = devices.choose('audioinput', 'stale')
    const actual = devices.choose('audioinput', 'actual')
    grants[1](true)
    expect(await actual).toBe(true)
    grants[0](true)
    expect(await stale).toBe(false)
    expect(await devices.choose('audioinput', 'busy')).toBe(false)
    expect(devices.state.getState().errors.audioinput).toContain('microphone access')
    const late = devices.choose('audioinput', 'late')
    close()
    grants[2](true)
    expect(await late).toBe(false)
    expect(devices.current('audioinput')).toBe('actual')
    expect(clock.pending).toBe(0)
  })
})

describe('call audio routing', () => {
  test('a refused or stalled speaker choice preserves the working route and can be retried', async () => {
    let allow = false
    const moves: string[] = []
    const { devices, clock } = controls({
      async verifyOutput(id) {
        if (id === 'denied' && !allow) throw new Error()
        if (id === 'stuck') await new Promise<void>(() => {})
      },
      async route(_, id) {
        moves.push(id)
      },
    })
    await devices.choose('audiooutput', 'private')
    const ready: boolean[] = []
    const off = devices.connect({} as HTMLAudioElement, live => ready.push(live))
    await drain()
    expect(await devices.choose('audiooutput', 'denied')).toBe(false)
    expect(devices.current('audiooutput')).toBe('private')
    expect(devices.retryChoice('audiooutput')).toBe('denied')
    allow = true
    expect(await devices.choose('audiooutput', devices.retryChoice('audiooutput'))).toBe(true)
    await drain()
    expect(ready.at(-1)).toBe(true)
    const pending = devices.choose('audiooutput', 'stuck')
    clock.advance(5000)
    expect(await pending).toBe(false)
    expect(devices.current('audiooutput')).toBe('denied')
    expect(moves).toEqual(['private', 'denied'])
    expect(ready).toEqual([false, true, false, true])
    off()
    expect(clock.pending).toBe(0)
  })

  test('a microphone test follows speaker removal and ignores a late playback failure', async () => {
    const output: FoundDevice = { kind: 'audiooutput', deviceId: 'private', label: 'Headphones' }
    let present = true
    const { devices, survey, clock } = controls({
      enumerate: async () => (present ? [output] : []),
      route: async () => {},
    })
    await devices.choose('audiooutput', 'private')
    const stream = {} as MediaStream
    let fail!: () => void
    let failed = false
    let played = 0
    const player = {
      srcObject: null,
      pause() {},
      play() {
        played++
        return new Promise<void>((_, reject) => {
          fail = reject
        })
      },
    } as unknown as HTMLAudioElement
    const close = playVoice(devices, player, stream, {
      failed: () => {
        failed = true
      },
    })
    expect(player.srcObject).toBeNull()
    await drain()
    expect(player.srcObject).toBe(stream)
    present = false
    survey.refresh()
    await drain()
    expect(player.srcObject).toBeNull()
    fail()
    await drain()
    expect(failed).toBe(false)
    present = true
    survey.refresh()
    await drain()
    expect(played).toBe(2)
    expect(player.srcObject).toBe(stream)
    close()
    expect(player.srcObject).toBeNull()
    expect(clock.pending).toBe(0)
  })

  test('a player stays silent while switching, even through a late sink and a reused element', async () => {
    const moves: string[] = []
    const done: (() => void)[] = []
    const { devices } = controls({
      route: (_, id) => {
        moves.push(id)
        return new Promise<void>(resolve => done.push(resolve))
      },
    })
    const player = {} as HTMLAudioElement
    const playback: boolean[] = []
    await devices.choose('audiooutput', 'left')
    const off = devices.connect(player, ready => playback.push(ready))
    await drain()
    off()
    await devices.choose('audiooutput', 'right')
    const close = devices.connect(player, ready => playback.push(ready))
    await drain()
    expect(moves).toEqual(['left'])
    done[0]()
    await drain()
    expect(moves).toEqual(['left', 'right'])
    expect(playback.includes(true)).toBe(false)
    done[1]()
    await drain()
    expect(playback.at(-1)).toBe(true)
    close()
  })

  test('unsupported outputs use the system route, refusals never leak to it', async () => {
    const { devices } = controls({
      canRoute: () => false,
      route: async () => {
        throw new Error()
      },
    })
    expect(await devices.choose('audiooutput', 'private')).toBe(false)
    expect(devices.current('audiooutput')).toBe('')
    const other = controls({
      route: async () => {
        throw new Error()
      },
    })
    await other.devices.choose('audiooutput', 'private')
    let playing = false
    const close = other.devices.connect({} as HTMLAudioElement, ready => {
      playing = ready
    })
    await drain()
    expect(playing).toBe(false)
    expect(other.devices.state.getState().errors.audiooutput).toContain('Audio paused')
    await other.devices.choose('audiooutput', '')
    expect(playing).toBe(true)
    close()
  })

  test('disconnection pauses every player and the selected speakers resume on return', async () => {
    const output: FoundDevice = { kind: 'audiooutput', deviceId: 'private', label: 'Headphones' }
    let present = true
    const { devices, survey } = controls({
      enumerate: async () => (present ? [output] : []),
      route: async () => {},
    })
    const leave = devices.attach({ change: async () => true })
    await drain()
    await devices.choose('audiooutput', 'private')
    const playing = [false, false]
    const cleanups = playing.map((_, i) =>
      devices.connect({} as HTMLAudioElement, ready => {
        playing[i] = ready
      })
    )
    await drain()
    expect(playing).toEqual([true, true])
    present = false
    survey.refresh()
    await drain()
    expect(playing).toEqual([false, false])
    expect(devices.current('audiooutput')).toBe('private')
    present = true
    survey.refresh()
    await drain()
    expect(playing).toEqual([true, true])
    cleanups.forEach(off => off())
    leave()
  })
})

test('a timed out sink stays silent and retry replaces only that element', async () => {
  const stuck = {} as HTMLAudioElement
  const healthy = {} as HTMLAudioElement
  const fresh = {} as HTMLAudioElement
  let release!: () => void
  const { devices, clock } = controls({
    route: async player => {
      if (player === stuck)
        await new Promise<void>(resolve => {
          release = resolve
        })
    },
  })
  await devices.choose('audiooutput', 'headset')
  const audible = new Set<HTMLAudioElement>()
  let failures = 0
  let replacements = 0
  const connect = (player: HTMLAudioElement) =>
    devices.connect(
      player,
      ready => {
        if (ready) audible.add(player)
        else audible.delete(player)
      },
      {
        failed: () => {
          failures++
        },
        replace: () => {
          replacements++
        },
      }
    )
  const closeStuck = connect(stuck)
  const closeHealthy = connect(healthy)
  await drain()
  clock.advance(5000)
  expect(failures).toBe(1)
  expect(devices.state.getState().errors.audiooutput).toContain('Audio paused')
  expect([...audible]).toEqual([healthy])
  await devices.choose('audiooutput', '')
  expect(replacements).toBe(1)
  closeStuck()
  const closeFresh = connect(fresh)
  release()
  await drain()
  expect(audible.has(stuck)).toBe(false)
  expect(audible.has(fresh) && audible.has(healthy)).toBe(true)
  closeHealthy()
  closeFresh()
  expect(clock.pending).toBe(0)
})
