import { useCallback, useEffect, useState } from 'react'

// The cameras and capture cards of this device, as the share setup lists them. Without camera
// access the browser names none of them.

export interface CaptureDevice {
  id: string
  label: string
}

export interface CaptureDevices {
  devices: CaptureDevice[]
  // The browser gave their names, so camera access was allowed.
  named: boolean
}

type Found = Pick<MediaDeviceInfo, 'kind' | 'deviceId' | 'label'>

// The capture devices among what the browser lists, numbered where it hides their names.
export const captureDevices = (found: readonly Found[]): CaptureDevices => {
  const video = found.filter(d => d.kind === 'videoinput' && d.deviceId !== '')
  return {
    devices: video.map((d, i) => ({ id: d.deviceId, label: d.label || `Camera ${i + 1}` })),
    named: video.some(d => d.label !== ''),
  }
}

const NONE: CaptureDevices = { devices: [], named: false }

const list = async (): Promise<CaptureDevices> => {
  try {
    return captureDevices(await navigator.mediaDevices.enumerateDevices())
  } catch {
    return NONE
  }
}

// The capture devices while `on`, kept up to date as devices come and go; `allow` asks for camera
// access so the list gets names, and `asked` says it did.
export function useCaptureDevices(on: boolean) {
  const [found, setFound] = useState<CaptureDevices>(NONE)
  const [asked, setAsked] = useState(false)
  const read = useCallback(() => void list().then(setFound), [])
  useEffect(() => {
    const devices = typeof navigator === 'undefined' ? undefined : navigator.mediaDevices
    if (!on || !devices?.enumerateDevices) return
    read()
    devices.addEventListener?.('devicechange', read)
    return () => devices.removeEventListener?.('devicechange', read)
  }, [on, read])
  const allow = useCallback(async () => {
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ video: true })
      for (const track of stream.getTracks()) track.stop()
    } catch {
      // The list stays unnamed.
    }
    setAsked(true)
    read()
  }, [read])
  return { ...found, asked, allow }
}
