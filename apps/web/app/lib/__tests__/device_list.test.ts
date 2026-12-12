import { describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import {
  DEVICE_REFRESH_MS,
  DEVICE_TIMEOUT_MS,
  DeviceSurvey,
  deviceOptions,
  listedDevices,
} from '../device_list'
import { mediaHardware, type FoundDevice } from '../platform/media_devices'
import { drain } from './fixtures'

const mic = { kind: 'audioinput', deviceId: 'one', label: 'Desk' } as const
const headset = { kind: 'audiooutput', deviceId: 'one', label: 'Headset' } as const

describe('call hardware', () => {
  test('one choice per kind and id, distinct labels, no opaque ids as names', () => {
    const list = listedDevices([
      { ...mic, deviceId: '' },
      { ...mic, deviceId: 'default' },
      { ...mic, label: '' },
      mic,
      { ...mic, deviceId: 'two' },
      { ...mic, deviceId: 'three', label: 'three' },
      { ...mic, deviceId: 'a'.repeat(513) },
      headset,
    ])
    expect(deviceOptions(list, 'audioinput')).toEqual([
      { id: 'one', label: 'Desk' },
      { id: 'two', label: 'Desk (2)' },
      { id: 'three', label: 'Microphone 3' },
    ])
    expect(deviceOptions(list, 'audiooutput')).toEqual([{ id: 'one', label: 'Headset' }])
  })

  test('open, hot plug and a shared interval refresh only while needed', async () => {
    const clock = new ManualTime()
    let calls = 0
    let updates = 0
    let listening = 0
    let hotPlug = () => {}
    const survey = new DeviceSurvey(
      {
        ...mediaHardware,
        watch(fn) {
          listening++
          hotPlug = fn
          return () => {
            listening--
          }
        },
        async enumerate() {
          calls++
          return calls > 2 ? [mic, headset] : [mic]
        },
      },
      clock
    )
    const close = survey.subscribe(() => {
      updates++
    })
    await drain()
    const closeMenu = survey.subscribe(() => {})
    await drain()
    expect([listening, calls, updates]).toEqual([1, 2, 1])
    closeMenu()
    hotPlug()
    await drain()
    expect(survey.get().found).toEqual([mic, headset])
    clock.advance(DEVICE_REFRESH_MS)
    await drain()
    expect([calls, updates]).toEqual([4, 2])
    close()
    hotPlug()
    clock.advance(DEVICE_REFRESH_MS)
    expect([calls, listening, clock.pending]).toEqual([4, 0, 0])
    expect(survey.get().found).toEqual([])
  })

  test('changes during a read coalesce and stale requests cannot replace newer devices', async () => {
    const clock = new ManualTime()
    const reads: ((raw: FoundDevice[]) => void)[] = []
    const survey = new DeviceSurvey(
      {
        ...mediaHardware,
        watch: () => () => {},
        enumerate: () => new Promise<FoundDevice[]>(done => reads.push(done)),
      },
      clock
    )
    const close = survey.subscribe(() => {})
    survey.refresh()
    survey.refresh()
    expect(reads).toHaveLength(1)
    clock.advance(DEVICE_TIMEOUT_MS)
    expect(survey.get().status).toBe('failed')
    expect(reads).toHaveLength(2)
    reads[1]([headset])
    reads[0]([mic])
    await drain()
    expect(survey.get().found).toEqual([headset])
    survey.refresh()
    close()
    reads[2]([mic])
    await drain()
    expect(survey.get().found).toEqual([])
    expect(clock.pending).toBe(0)
  })

  test('enumeration never prompts, explicit permission releases every track and refreshes', async () => {
    const requests: unknown[] = []
    let stops = 0
    let reads = 0
    const track = {
      stop() {
        stops++
      },
    }
    const survey = new DeviceSurvey(
      {
        ...mediaHardware,
        watch: () => () => {},
        enumerate: async () => {
          reads++
          return []
        },
        capture: async request => {
          requests.push(request)
          return { getTracks: () => [track, track] } as unknown as MediaStream
        },
      },
      new ManualTime()
    )
    const close = survey.subscribe(() => {})
    await drain()
    expect(requests).toEqual([])
    await survey.allow('audioinput')
    await survey.allow('videoinput')
    await drain()
    close()
    expect(requests).toEqual([{ audio: true }, { video: true }])
    expect(stops).toBe(4)
    expect(reads).toBe(3)
  })
})
