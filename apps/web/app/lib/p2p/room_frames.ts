import { utf8 } from './canonical'

// Frames of a room: the `frame` register (one per frame id) names a channel that a page outside
// the room may show through a bridge the room is published on, who it shows it to, and the
// parent origins that may embed it. The bridge's instance keeps the frame's public id and the
// secret its read key comes from; neither enters the room.

export const FRAMES_PER_ROOM = 50
export const FRAME_ORIGINS_MAX = 20
const ID_MAX = 64
const ORIGIN_MAX = 300

// Who a frame shows its channel to. A room has no frame for members only: they read it on their
// own devices.
export const FRAME_MODES = ['public_read', 'public_chat', 'read_link', 'voice'] as const
export type FrameMode = (typeof FRAME_MODES)[number]

export interface RoomFrame {
  id: string
  ch: string
  mode: FrameMode
  on: boolean
  // The frame offers a text box where guests may send.
  composer: boolean
  origins: string[]
  // Raised to end the frame's sessions and its read key.
  rev: number
}

type Fields = Record<string, unknown>

const shortId = (x: unknown): x is string => typeof x === 'string' && x !== '' && x.length <= ID_MAX

const isMode = (x: unknown): x is FrameMode => FRAME_MODES.some(m => m === x)

// An HTTP or HTTPS origin without a path, as a browser names a parent page.
export const frameOrigin = (text: string): string | null => {
  if (text.length > ORIGIN_MAX) return null
  try {
    const url = new URL(text)
    if (url.protocol !== 'http:' && url.protocol !== 'https:') return null
    if (url.pathname !== '/' || url.search || url.hash || url.username || url.password) return null
    return url.origin
  } catch {
    return null
  }
}

const originList = (x: unknown): x is string[] =>
  Array.isArray(x) &&
  x.length <= FRAME_ORIGINS_MAX &&
  x.every(o => typeof o === 'string' && frameOrigin(o) !== null)

// A `frame` write that is read: a removal (`gone`), or a whole frame.
export function validFrame(c: Fields): boolean {
  if (!shortId(c.id)) return false
  if (utf8(JSON.stringify(c)).length > 4096) return false
  if (c.gone === true) return true
  return (
    (c.gone === undefined || c.gone === false) &&
    shortId(c.ch) &&
    isMode(c.mode) &&
    typeof c.on === 'boolean' &&
    typeof c.composer === 'boolean' &&
    originList(c.origins) &&
    Number.isSafeInteger(c.rev) &&
    (c.rev as number) >= 0 &&
    // A private read link names the pages that may show it.
    (c.mode !== 'read_link' || c.origins.length > 0)
  )
}

export function frameOf(c: Fields | undefined | null): RoomFrame | null {
  if (!c || c.gone || !validFrame(c)) return null
  const { id, ch, mode, on, composer, origins, rev } = c
  return shortId(id) && shortId(ch) && isMode(mode) && originList(origins)
    ? {
        id,
        ch,
        mode,
        on: on === true,
        composer: composer === true,
        origins: [...new Set(origins.map(o => frameOrigin(o) as string))].sort(),
        rev: rev as number,
      }
    : null
}

export interface FrameWrite<T extends Fields> {
  id: string
  ts: number
  c: T
}

// The room cap, applied after one signed value per frame was chosen: the oldest writes stay.
export function keptFrames<T extends Fields>(
  values: readonly FrameWrite<T>[]
): ReadonlyMap<string, T> {
  const sorted = [...values].sort(
    (a, b) => a.ts - b.ts || (a.id < b.id ? -1 : a.id === b.id ? 0 : 1)
  )
  const kept = new Map<string, T>()
  for (const write of sorted) {
    const c = write.c
    if (typeof c.id !== 'string' || c.gone === true) continue
    kept.set(c.id, c)
    if (kept.size === FRAMES_PER_ROOM) break
  }
  return kept
}

// The frames a room's summary lists, by id.
export const roomFrames = (frames: Record<string, Fields> | undefined | null): RoomFrame[] =>
  Object.values(frames ?? {})
    .flatMap(c => {
      const f = frameOf(c)
      return f ? [f] : []
    })
    .sort((a, b) => (a.id < b.id ? -1 : 1))

export const FRAMES_FULL_TEXT = `A server has at most ${FRAMES_PER_ROOM} frames`
export const FRAME_ORIGINS_TEXT = `Enter up to ${FRAME_ORIGINS_MAX} full HTTP or HTTPS origins without a path`
export const FRAME_LINK_ORIGINS_TEXT = 'Set at least one allowed origin for this widget'

// The id and, for a private read link, the key the bridge's instance keeps for a frame.
export interface FrameLink {
  frame: string
  id: string
  key?: string
}

// What a manager sets on a frame. `renew` ends the frame's sessions and its read key.
export type FrameChange =
  | { remove: true }
  | {
      ch: string
      mode: FrameMode
      on: boolean
      composer: boolean
      origins: string[]
      renew?: boolean
    }

const LINKS_MAX = FRAMES_PER_ROOM

// The links a bridge answered with; entries that do not hold together are left out.
export const frameLinksOf = (raw: unknown): FrameLink[] => {
  if (!Array.isArray(raw)) return []
  const out: FrameLink[] = []
  for (const x of raw.slice(0, LINKS_MAX)) {
    if (typeof x !== 'object' || x === null) continue
    const { frame, id, key } = x as Fields
    if (!shortId(frame) || typeof id !== 'string' || !/^r[a-f0-9]{32}$/.test(id)) continue
    out.push({
      frame,
      id,
      ...(typeof key === 'string' && /^[a-f0-9]{64}$/.test(key) ? { key } : {}),
    })
  }
  return out
}
