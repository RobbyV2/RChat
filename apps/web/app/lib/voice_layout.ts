import type { CallLog } from './types'

export const TILE_GAP = 8
const TILE_ASPECT = 16 / 9
const SPREAD = 0.85

export interface GridFit {
  cols: number
  width: number
  height: number
}

export const maxColumns = (count: number) => {
  if (count <= 1) return 1
  if (count <= 4) return 2
  if (count <= 9) return 3
  return 4
}

export function gridPages(count: number, box: { width: number; height: number }) {
  const size = box.width > box.height ? 6 : 4
  return { size, count: Math.ceil(count / size) }
}

export const fitGrid = (
  count: number,
  width: number,
  height: number,
  gap = TILE_GAP,
  minWidth = 150
): GridFit => {
  const n = Math.max(1, count)
  const fits: GridFit[] = []
  for (let cols = 1; cols <= Math.min(n, maxColumns(n)); cols++) {
    const rows = Math.ceil(n / cols)
    const byWidth = (width - gap * (cols - 1)) / cols
    const byHeight = ((height - gap * (rows - 1)) / rows) * TILE_ASPECT
    const w = Math.floor(Math.max(0, Math.min(byWidth, byHeight)))
    fits.push({ cols, width: w, height: Math.floor(w / TILE_ASPECT) })
  }
  const largest = Math.max(...fits.map(f => f.width))
  const fit = fits.findLast(f => f.width >= largest * SPREAD) ?? fits[0]
  if (fit.width >= minWidth || width <= 0) return fit
  const cols = Math.max(1, Math.min(maxColumns(n), Math.floor((width + gap) / (minWidth + gap))))
  const w = Math.floor((width - gap * (cols - 1)) / cols)
  return { cols, width: w, height: Math.floor(w / TILE_ASPECT) }
}

export const toggleFocus = (current: string | null, key: string) => (current === key ? null : key)

export const keepFocus = (current: string | null, keys: string[]) =>
  current !== null && keys.includes(current) ? current : null

export const screenKey = (user: string) => `${user}:screen`

// The stage shows every share as a tile of its own, ahead of the people, so
// someone sharing with their camera on has two tiles.
export const stageTiles = <T>(people: T[], screenOf: (person: T) => T | null): T[] => [
  ...people.flatMap(p => {
    const screen = screenOf(p)
    return screen === null ? [] : [screen]
  }),
  ...people,
]

// Whose share ended while the reader watched it, so its tile can say so: `watched` are the
// people whose share the reader watched a moment ago. Someone stays listed until they share
// again or leave the call (the reader can also close the tile).
export const endedShares = (
  ended: readonly string[],
  watched: readonly string[],
  now: { sharing: readonly string[]; present: readonly string[] }
): string[] =>
  [...ended, ...watched.filter(who => !ended.includes(who))].filter(
    who => now.present.includes(who) && !now.sharing.includes(who)
  )

// Past `n` people, the stage shows the `n` who spoke last (and those `keep` names, like your own
// tile), in their usual order; the others are counted. Nobody heard yet ranks by that order.
export const lastSpeakers = <T>(
  people: readonly T[],
  key: (p: T) => string,
  spokeAt: ReadonlyMap<string, number>,
  n: number,
  keep: (p: T) => boolean = () => false
): { shown: T[]; more: number } => {
  if (people.length <= n) return { shown: [...people], more: 0 }
  const kept = people.filter(keep)
  const ranked = people
    .map((p, i) => ({ p, i, at: spokeAt.get(key(p)) ?? -Infinity }))
    .filter(r => !keep(r.p))
    .sort((x, y) => y.at - x.at || x.i - y.i)
    .slice(0, Math.max(0, n - kept.length))
  const pick = new Set<T>([...kept, ...ranked.map(r => r.p)])
  return { shown: people.filter(p => pick.has(p)), more: people.length - pick.size }
}

// The camera layer a tile of this height (CSS pixels, at `density` device pixels each) needs:
// the low layer is a quarter of the camera's height and the middle one half of it.
export const tileQuality = (height: number, density = 1): 'l' | 'm' | 'h' => {
  const px = height * Math.min(Math.max(density, 1), 2)
  return px <= 270 ? 'l' : px <= 540 ? 'm' : 'h'
}

export interface LiveShare {
  key: string
  id: string
  own: boolean
}

// A share that the stage hasn't seen yet takes the focus, once: after the
// user leaves it, the same share never takes it again. Your own share never
// takes it; you already know what you are showing.
export const autoFocus = (
  seen: ReadonlySet<string>,
  shares: LiveShare[]
): { focus: string | null; seen: ReadonlySet<string> } => {
  const fresh = shares.filter(s => !s.own && !seen.has(s.id))
  if (!fresh.length) return { focus: null, seen }
  return { focus: fresh[fresh.length - 1].key, seen: new Set([...seen, ...fresh.map(s => s.id)]) }
}

export type LinkQuality = 'good' | 'connecting' | 'bad'

export const linkQuality = (states: RTCPeerConnectionState[]): LinkQuality => {
  if (states.some(s => s === 'failed' || s === 'disconnected')) return 'bad'
  if (states.some(s => s === 'new' || s === 'connecting')) return 'connecting'
  return 'good'
}

export type CallTone = 'ringing' | 'active' | 'ended' | 'declined' | 'missed'

export const callTone = (call: CallLog): CallTone => {
  if (call.ended_at === null) return call.answered_at === null ? 'ringing' : 'active'
  if (call.outcome === 'completed' && call.answered_at !== null) return 'ended'
  return call.outcome === 'declined' ? 'declined' : 'missed'
}

export const fmtDuration = (s: number) => {
  const pad = (n: number) => String(n).padStart(2, '0')
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  const sec = s % 60
  return h > 0 ? `${h}:${pad(m)}:${pad(sec)}` : `${m}:${pad(sec)}`
}

export const spokenDuration = (s: number) => {
  if (s < 60) return 'a few seconds'
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  const part = (n: number, unit: string) => `${n} ${unit}${n === 1 ? '' : 's'}`
  if (h === 0) return part(m, 'minute')
  return m === 0 ? part(h, 'hour') : `${part(h, 'hour')} ${part(m, 'minute')}`
}

export interface SelfAudio {
  muted: boolean
  deafened: boolean
  restoreMute: boolean
}

export const SELF_AUDIO_IDLE: SelfAudio = { muted: false, deafened: false, restoreMute: false }

export const toggleMicAudio = (s: SelfAudio): SelfAudio =>
  s.deafened ? SELF_AUDIO_IDLE : { ...s, muted: !s.muted }

export const toggleDeafenAudio = (s: SelfAudio): SelfAudio =>
  s.deafened
    ? { muted: s.restoreMute, deafened: false, restoreMute: false }
    : { muted: true, deafened: true, restoreMute: s.muted }

// Room layout exports personal pins alongside the legacy single-focus helpers. The pin list is
// local to the viewer and never changes the room's shared spotlight.
export { MAX_TILE_PINS, keepPins, readPins, togglePin, writePins } from './tile_pins'
