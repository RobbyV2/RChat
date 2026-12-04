import { describe, expect, test } from 'bun:test'
import { captureDevices } from '../capture_devices'

const device = (kind: MediaDeviceKind, deviceId: string, label = '') => ({ kind, deviceId, label })

describe('capture devices', () => {
  test('cameras and capture cards are listed with their names, other devices are not', () => {
    expect(
      captureDevices([
        device('audioinput', 'mic', 'Desk mic'),
        device('videoinput', 'cam', 'Front camera'),
        device('videoinput', 'card', 'Capture card'),
        device('audiooutput', 'out', 'Speakers'),
      ])
    ).toEqual({
      devices: [
        { id: 'cam', label: 'Front camera' },
        { id: 'card', label: 'Capture card' },
      ],
      named: true,
    })
  })

  test('without camera access the list is unnamed or empty', () => {
    expect(captureDevices([device('videoinput', ''), device('videoinput', '')])).toEqual({
      devices: [],
      named: false,
    })
    expect(captureDevices([device('videoinput', 'a'), device('videoinput', 'b')])).toEqual({
      devices: [
        { id: 'a', label: 'Camera 1' },
        { id: 'b', label: 'Camera 2' },
      ],
      named: false,
    })
  })
})
