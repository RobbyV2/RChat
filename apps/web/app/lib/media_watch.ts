import { isRecord, randomHex } from './bytes'

export type WatchSource = 'camera' | 'screen'
export type MediaSources = Record<WatchSource, string | null>
const sources = ['camera', 'screen'] as const
export const emptySources = (): MediaSources => ({ camera: null, screen: null })
export const captureId = () => randomHex(8)

// The known media sources of a message, copied; sources a newer version adds are left out. Null
// when a known one is missing or malformed.
export function readSources(value: unknown): MediaSources | null {
  if (!isRecord(value)) return null
  const out = emptySources()
  for (const source of sources) {
    const id = value[source]
    if (id !== null && !(typeof id === 'string' && /^[0-9a-f]{16}$/.test(id))) return null
    out[source] = id
  }
  return out
}

export interface WatchControl {
  watching: boolean
  set: (watching: boolean) => void
}

// One pair of participants on one call connection. Each new capture gets its own ID.
export class MediaWatch {
  readonly available = emptySources()
  private selected = emptySources()
  private requested = emptySources()

  offer(camera: boolean, screen: boolean, ids?: MediaSources) {
    let stopped = false
    for (const source of sources) {
      const on = source === 'camera' ? camera : screen
      // Older senders announce availability without a capture ID. Their receiver can still
      // choose when to display it or play its audio.
      const id = on ? (ids ? ids[source] : (this.available[source] ?? captureId())) : null
      if (id !== this.available[source] && this.selected[source] !== null) {
        this.selected[source] = null
        stopped = true
      }
      this.available[source] = id
    }
    return stopped ? { ...this.selected } : null
  }

  viewing(source: WatchSource) {
    return this.selected[source] !== null && this.selected[source] === this.available[source]
  }

  control(source: WatchSource, send: (watch: MediaSources) => void): WatchControl | null {
    const id = this.available[source]
    if (id === null) return null
    return {
      watching: this.viewing(source),
      set: on => {
        if (this.available[source] !== id || this.viewing(source) === on) return
        this.selected[source] = on ? id : null
        send({ ...this.selected })
      },
    }
  }

  accept(watch: MediaSources, local: MediaSources) {
    let changed = false
    for (const source of sources) {
      const id = watch[source]
      if (id !== null && id !== local[source]) continue
      if (this.requested[source] !== id) changed = true
      this.requested[source] = id
    }
    return changed
  }

  sends(source: WatchSource, current: string | null) {
    return current !== null && this.requested[source] === current
  }
}
