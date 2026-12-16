import { create } from 'zustand'
import type { ShareSource } from './screen'
import {
  DEFAULT_SHARE_OPTIONS,
  SHARE_OPTIONS,
  shareFrom,
  shareTarget,
  type ShareCaps,
  type ShareOptions,
} from './screen_options'

interface ShareState {
  options: ShareOptions
  // Read from this device's storage; true once done.
  loaded: boolean
  change: (patch: Partial<ShareOptions>) => void
}

// This device's screen share setting, the same for every account on it.
export const useShareOptions = create<ShareState>(set => ({
  options: DEFAULT_SHARE_OPTIONS,
  loaded: false,
  change: patch => {
    const options = { ...shareOptions(), ...patch }
    SHARE_OPTIONS.write(options)
    set({ options, loaded: true })
  },
}))

// The question before a share starts (what to send): `start` runs once the sharer chose. One for
// the device, since one call holds the media at a time.
export const useShareSetup = create<{ start: (() => void) | null; audioApp: string | null }>(
  () => ({ start: null, audioApp: null })
)

// The setting as stored, read on first use.
export const shareOptions = (): ShareOptions => {
  if (!useShareOptions.getState().loaded)
    useShareOptions.setState({ options: SHARE_OPTIONS.read(), loaded: true })
  return useShareOptions.getState().options
}

// What the calls of one account share with: this device's setting inside the caps of the
// account's instance.
export const shareSource = (caps: () => ShareCaps): ShareSource => ({
  from: () => {
    const from = shareFrom(shareOptions())
    return from.kind === 'device' ? from : { ...from, audioApp: useShareSetup.getState().audioApp }
  },
  target: () => shareTarget(shareOptions(), caps()),
  audio: () => shareOptions().audio,
  preview: () => shareOptions().preview,
  subscribe: changed => useShareOptions.subscribe(changed),
})
