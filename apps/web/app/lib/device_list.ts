import type { Cancel, Scheduler } from './clock'
import { mediaHardware, type FoundDevice, type MediaHardware } from './platform/media_devices'
import { time } from './platform/time'

export interface DeviceList {
  status: 'loading' | 'ready' | 'failed'
  found: readonly FoundDevice[]
}

export const DEVICE_REFRESH_MS = 15_000
export const DEVICE_TIMEOUT_MS = 5000
const EMPTY: DeviceList = { status: 'loading', found: [] }
export const noDeviceList = () => EMPTY
export const DEVICE_ID_MAX = 512

// Device names stay in memory and never serve as identifiers.
export const listedDevices = (raw: readonly FoundDevice[]) => {
  const unique = new Map<string, FoundDevice>()
  for (const { kind, deviceId, label } of raw.slice(0, 512)) {
    if (!deviceId || deviceId.length > DEVICE_ID_MAX) continue
    const key = kind + ':' + deviceId
    if (unique.get(key)?.label) continue
    const name = label.trim().slice(0, 256)
    unique.set(key, { kind, deviceId, label: name === deviceId ? '' : name })
  }
  return [...unique.values()]
}

export function deviceOptions(found: readonly FoundDevice[], kind: MediaDeviceKind) {
  const devices = found.filter(d => d.kind === kind && d.deviceId !== 'default')
  const noun = kind === 'audioinput' ? 'Microphone' : kind === 'audiooutput' ? 'Speaker' : 'Camera'
  const count = new Map<string, number>()
  const labels = devices.map(({ label }, i) => label || `${noun} ${i + 1}`)
  return devices.map((device, i) => {
    const label = labels[i]
    const n = (count.get(label) ?? 0) + 1
    count.set(label, n)
    return { id: device.deviceId, label: n === 1 ? label : `${label} (${n})` }
  })
}

// Settings, the call and the share picker share one listener and one poll. A change during
// enumeration asks for one more pass. A late pass cannot repopulate a closed list.
export class DeviceSurvey {
  private value = EMPTY
  private watchers = new Set<() => void>()
  private stop: Cancel | null = null
  private timeout: Cancel | null = null
  private again = false
  private request = 0

  constructor(
    readonly hardware: MediaHardware,
    private clock: Scheduler
  ) {}

  get = () => this.value

  subscribe = (changed: () => void): Cancel => {
    this.watchers.add(changed)
    if (!this.stop) {
      const off = this.hardware.watch(this.refresh)
      const cancel = this.clock.every(DEVICE_REFRESH_MS, this.refresh)
      this.stop = () => {
        off()
        cancel()
      }
    }
    this.refresh()
    return () => {
      this.watchers.delete(changed)
      if (this.watchers.size) return
      this.stop?.()
      this.stop = null
      this.timeout?.()
      this.timeout = null
      this.request++
      this.again = false
      this.value = EMPTY
    }
  }

  refresh = () => {
    if (!this.stop) return
    if (this.timeout) {
      this.again = true
      return
    }
    const pass = ++this.request
    const finish = (raw: readonly FoundDevice[] | null) => {
      if (pass !== this.request) return
      this.request++
      this.timeout?.()
      this.timeout = null
      const next: DeviceList = raw
        ? { status: 'ready', found: listedDevices(raw) }
        : { status: 'failed', found: this.value.found }
      const previous = this.value
      const repeat = this.again
      this.again = false
      if (
        next.status !== previous.status ||
        next.found.length !== previous.found.length ||
        next.found.some(({ kind, deviceId, label }, i) => {
          const old = previous.found[i]
          return kind !== old.kind || deviceId !== old.deviceId || label !== old.label
        })
      ) {
        this.value = next
        for (const watch of this.watchers) watch()
      }
      if (repeat) this.refresh()
    }
    this.timeout = this.clock.after(DEVICE_TIMEOUT_MS, () => finish(null))
    void this.hardware.enumerate().then(finish, () => finish(null))
  }

  outputDeadline(cancel: Cancel) {
    return this.clock.after(DEVICE_TIMEOUT_MS, cancel)
  }

  async verifyOutput(id: string, signal: AbortSignal) {
    if (!id) return
    if (!this.hardware.canRoute()) throw new Error('Output choice unavailable')
    await new Promise<void>((resolve, reject) => {
      const cancel = () => finish(false)
      const finish = (allowed: boolean) => {
        stop()
        signal.removeEventListener('abort', cancel)
        if (allowed) resolve()
        else reject(new Error('Output unavailable'))
      }
      const stop = this.outputDeadline(cancel)
      signal.addEventListener('abort', cancel, { once: true })
      void this.hardware.verifyOutput(id).then(() => finish(true), cancel)
    })
  }

  async allow(kind: 'audioinput' | 'videoinput') {
    try {
      const stream = await this.hardware.capture(
        kind === 'audioinput' ? { audio: true } : { video: true }
      )
      for (const track of stream.getTracks()) track.stop()
    } finally {
      this.refresh()
    }
  }
}

export const deviceSurvey = new DeviceSurvey(mediaHardware, time())
