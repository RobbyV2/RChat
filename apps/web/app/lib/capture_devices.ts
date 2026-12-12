import { useCallback, useState, useSyncExternalStore } from 'react'
import { deviceOptions, deviceSurvey, listedDevices, noDeviceList } from './device_list'
import type { FoundDevice } from './platform/media_devices'

export interface CaptureDevice {
  id: string
  label: string
}

export interface CaptureDevices {
  devices: CaptureDevice[]
  named: boolean
}

export const captureDevices = (raw: readonly FoundDevice[]): CaptureDevices => {
  const found = listedDevices(raw)
  return {
    devices: deviceOptions(found, 'videoinput'),
    named: found.some(d => d.kind === 'videoinput' && d.label !== ''),
  }
}

const idle = () => () => {}

export function useCaptureDevices(on: boolean) {
  const { found } = useSyncExternalStore(
    on ? deviceSurvey.subscribe : idle,
    on ? deviceSurvey.get : noDeviceList,
    noDeviceList
  )
  const [asked, setAsked] = useState(false)
  const allow = useCallback(async () => {
    await deviceSurvey.allow('videoinput').catch(() => {})
    setAsked(true)
  }, [])
  return { ...captureDevices(found), asked, allow }
}
