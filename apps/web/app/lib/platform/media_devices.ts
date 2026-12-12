import type { Cancel } from '../clock'

export type FoundDevice = Pick<MediaDeviceInfo, 'kind' | 'deviceId' | 'label'>

export interface MediaHardware {
  enumerate(): Promise<readonly FoundDevice[]>
  watch(refresh: () => void): Cancel
  capture(request: MediaStreamConstraints): Promise<MediaStream>
  canRoute(): boolean
  canChooseOutput(): boolean
  chooseOutput(): Promise<FoundDevice>
  verifyOutput(id: string): Promise<void>
  route(player: HTMLMediaElement, id: string): Promise<void>
}

type OutputPicker = MediaDevices & { selectAudioOutput?(): Promise<MediaDeviceInfo> }
const hardware = (): OutputPicker | undefined =>
  typeof navigator === 'undefined' ? undefined : navigator.mediaDevices

export const mediaHardware: MediaHardware = {
  async enumerate() {
    const api = hardware()
    if (!api?.enumerateDevices) throw new Error("Can't list devices here.")
    return api.enumerateDevices()
  },
  watch(refresh) {
    const api = hardware()
    const visible = () => {
      if (document.visibilityState === 'visible') refresh()
    }
    api?.addEventListener?.('devicechange', refresh)
    if (typeof document !== 'undefined') document.addEventListener?.('visibilitychange', visible)
    return () => {
      api?.removeEventListener?.('devicechange', refresh)
      if (typeof document !== 'undefined')
        document.removeEventListener?.('visibilitychange', visible)
    }
  },
  async capture(request) {
    const api = hardware()
    if (!api?.getUserMedia) throw new Error('Media capture is unavailable here.')
    return api.getUserMedia(request)
  },
  canRoute: () =>
    typeof HTMLMediaElement !== 'undefined' &&
    typeof HTMLMediaElement.prototype.setSinkId === 'function',
  canChooseOutput: () => typeof hardware()?.selectAudioOutput === 'function',
  async chooseOutput() {
    const api = hardware()
    if (!api?.selectAudioOutput) throw new Error('Choose speakers in system settings.')
    return api.selectAudioOutput()
  },
  async verifyOutput(id) {
    // Permission to list an output does not guarantee permission to use it.
    // Try a silent element before disturbing any working call player.
    await new Audio().setSinkId(id)
  },
  async route(player, id) {
    if (typeof player.setSinkId === 'function') await player.setSinkId(id)
    else if (id) throw new Error('Choose speakers in system settings.')
  },
}
