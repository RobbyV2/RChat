import { jsonText } from './canonical'
import { answer, core } from './core_load'
import { registerKept, registerRead } from './register_read'

// Frames of a room: the `frame` register (one per frame id) names a channel that a page outside
// the room may show through a bridge the room is published on, who it shows it to, and the
// parent origins that may embed it. The bridge's instance keeps the frame's public id and the
// secret its read key comes from; neither enters the room.

export const FRAMES_PER_ROOM = 50
export const FRAME_ORIGINS_MAX = 20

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

// An HTTP or HTTPS origin without a path, as a browser names a parent page.
export const frameOrigin = (text: string): string | null => core().frameOrigin(text) ?? null

// A `frame` write that is read: a removal (`gone`), or a whole frame.
export function validFrame(c: Fields): boolean {
  return registerRead('frame', c).valid
}

export function frameOf(c: Fields | undefined | null): RoomFrame | null {
  return c ? registerRead<RoomFrame>('frame', c).read : null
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
  return registerKept('frame', values)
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

// The links a bridge answered with; entries that do not hold together are left out.
export const frameLinksOf = (raw: unknown): FrameLink[] =>
  answer(core().frameLinksOf(jsonText(raw)))
