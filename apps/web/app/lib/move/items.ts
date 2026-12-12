// What both devices show while a move runs: one row per account, its settings, each P2P
// identity and its files, with bytes, rate and time left.
import type { Clock } from '../clock'

export type ItemKind = 'account' | 'settings' | 'identity' | 'files'
export type ItemState = 'waiting' | 'moving' | 'done' | 'already' | 'refused' | 'skipped'

export interface Item {
  // The part's id on the wire.
  id: string
  kind: ItemKind
  origin: string
  username: string
  // The identity's name, for identity and files rows.
  name: string | null
  state: ItemState
  reason: string | null
  // Something to know about a part that went through.
  note: string | null
  done: number
  total: number
}

export const SIGN_IN_YOURSELF = 'Sign in yourself'
export const ENCRYPTION_READY = 'Encrypted messages are ready here'
export const ENCRYPTION_WAITS = 'Approve this device from another one to read encrypted messages'
export const FILES_TOO_BIG =
  "Too large for this site's limit. They load again from contacts, or use a file"
export const NEEDS_ACCOUNT = 'Sign in to this account to bring its P2P identity, or use a file'

export const item = (
  id: string,
  kind: ItemKind,
  origin: string,
  username: string,
  name: string | null = null,
  total = 0
): Item => ({
  id,
  kind,
  origin,
  username,
  name,
  state: 'waiting',
  reason: null,
  note: null,
  done: 0,
  total,
})

export const settled = (i: Item) => i.state !== 'waiting' && i.state !== 'moving'

const WINDOW_MS = 5000

// Bytes per second over the last few seconds, and the time the rest takes at that rate.
export class Meter {
  private marks: [number, number][] = []
  private bytes = 0

  constructor(private clock: Clock) {}

  add(n: number) {
    this.bytes += n
    const now = this.clock.elapsed()
    this.marks.push([now, this.bytes])
    while (this.marks.length > 2 && now - this.marks[0][0] > WINDOW_MS) this.marks.shift()
  }

  get total() {
    return this.bytes
  }

  // Bytes per second, or 0 before two marks or after a quiet window.
  rate(): number {
    const now = this.clock.elapsed()
    const first = this.marks[0]
    const last = this.marks[this.marks.length - 1]
    if (!first || !last || first === last || now - last[0] > WINDOW_MS) return 0
    const ms = Math.max(1, now - first[0])
    return ((last[1] - first[1]) * 1000) / ms
  }

  // Seconds until `left` bytes are through, or null while the rate is unknown.
  eta(left: number): number | null {
    const rate = this.rate()
    return rate > 0 ? Math.ceil(left / rate) : null
  }
}

export interface Totals {
  done: number
  total: number
  rate: number
  eta: number | null
}

export const totals = (items: readonly Item[], meter: Meter): Totals => {
  const total = items.reduce((n, i) => n + i.total, 0)
  const done = items.reduce((n, i) => n + (settled(i) ? i.total : Math.min(i.done, i.total)), 0)
  return { done, total, rate: meter.rate(), eta: meter.eta(Math.max(0, total - done)) }
}

export const fmtEta = (seconds: number | null) => {
  if (seconds === null) return ''
  if (seconds < 60) return `${seconds} s left`
  if (seconds < 3600) return `${Math.ceil(seconds / 60)} min left`
  return `${Math.floor(seconds / 3600)} h ${Math.ceil((seconds % 3600) / 60)} min left`
}

// The path a move takes, as both devices say it.
export type Path = 'site' | 'direct' | 'relay'

export const pathText = (path: Path, limitBytes: number | null, fmt: (n: number) => string) => {
  switch (path) {
    case 'site':
      return limitBytes === null
        ? 'Through this site'
        : `Through this site, up to ${fmt(limitBytes)}`
    case 'direct':
      return 'Direct between your devices'
    case 'relay':
      return 'Through your relay'
  }
}
