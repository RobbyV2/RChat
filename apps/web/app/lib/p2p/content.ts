import type { RichEmbed } from '../types'
import { isRecord } from '../bytes'
import { reactionKey } from '../reactions'
import { bytesOf, jsonText } from './canonical'
import { answer, core } from './core_load'
import type { KeyPair } from './keys'

// The content of room events, as both formats carry it (v1 in DMs, v2 in P2P servers): its types,
// size limits and checks. The P2P module checks it.

// `move`: written by a new device right after a device move, on top of the room heads it brought
// along, so the old device's events before the move stay vouched for (see sync).
// `call`: the log row of a call, written by the caller once it is over.
export type PollEvent = 'ballot' | 'poll_state' | 'poll_opt'
export const POLL_EVENTS: readonly string[] = ['ballot', 'poll_state', 'poll_opt']
// `purge`: deletes many messages at once, the ones it lists or the ones a range covers.
export type EvType =
  | 'msg'
  | 'edit'
  | 'redact'
  | 'react'
  | 'line_react'
  | 'pin'
  | 'revent'
  | 'move'
  | 'call'
  | 'unembed'
  | 'purge'
  | PollEvent

// A type name a newer version may use.
export const isTypeName = (x: unknown): x is string =>
  typeof x === 'string' && /^[a-z][a-z0-9_]{0,31}$/.test(x)

// A file in a message: its root hash `h` over the 1 MiB block hashes, its
// size and block count, and what the sender says about it. `name`, `mime` and the thumbnail are
// claims: what a received file is shown as is decided from its bytes only.
export interface Attachment {
  h: string
  size: number
  blocks: number
  name: string
  mime: string
  spoiler?: true
  // Pixel size of an image or video, and the length of a video or audio file in ms.
  w?: number
  h_px?: number
  dur?: number
  // A JPEG preview of at most 6 KiB (b64u), checked again before it is shown.
  thumb?: string
  // The image's ThumbHash (base64url, at most 64 characters), read only when shown.
  th?: string
  // A description of the image, read only when shown (`altText`).
  alt?: string
}

// A forwarded copy: who wrote it, when, and what.
export interface Fwd {
  name: string
  ts: number
  body: string
  att?: Attachment[]
  // The frozen public tally, decoded when this copy is displayed.
  poll?: unknown
  // The original's event id: whoever has that event can find it. Nothing for anyone else.
  ev?: string
  // Where it's from, as the sender chose to show it.
  src?: FwdSrc
}

// A direct message, or a room's (`rn`) or server's name and its channel's (`cn`).
export type FwdSrc = { dm: true } | { rn: string; cn?: string }

// What a copy says of where it's from, each part null when it is missing or malformed, and what
// it says of its original (to check against the original before vouching for it). Read without a
// strike: `ev` and `src` are never part of the content check.
export interface FwdPlace {
  ev: string | null
  dm: boolean
  rn: string | null
  cn: string | null
  ts: number
  body: string
  // The files the copy carries, as it describes them; null when one is malformed.
  atts: Attachment[] | null
}

export interface MsgContent {
  poll?: unknown
  body: string
  reply?: string
  // The reply does not ping the author of the message it answers. Read with `replyPings`.
  noping?: unknown
  mentions?: string[]
  fwd?: Fwd
  att?: Attachment[]
  // Rich embeds, read only when shown (`shownEmbeds`).
  emb?: RichEmbed[]
  // Link previews the sender built, read only when shown (`shownPreviews`).
  prev?: unknown
  // Seconds. In server rooms readers derive the rule independently of this hint.
  exp?: unknown
  // P2P servers: the channel, a mention of everyone (shown as one only when the sender may), and
  // the thread's root (a top-level message of the same channel).
  ch?: string
  everyone?: true
  here?: true
  roles?: string[]
  thread?: string
  // A post through one of the room's webhooks: the webhook's id and the post's id on its
  // keeper's instance. Read only when shown.
  hook?: string
  hp?: string
  // A runner's post for an automation doc: the doc (`via`) and its slot. Read only when shown.
  via?: unknown
  slot?: unknown
  // Interactive controls on an automation alert card. Older peers ignore this field.
  components?: unknown
}

// Whether a reply pings the author of the message it answers: unless its sender turned that off.
export const replyPings = (c: unknown) => !isRecord(c) || c.noping !== true

export interface EditContent {
  target: string
  body: string
  // A preview-only edit carries the currently shown body for readers of earlier versions.
  noemb?: boolean
  noemb_after?: string
  // Link previews for the new text, in place of the message's own.
  prev?: unknown
  // New descriptions of the message's images by root hash (empty removes one), read only when
  // shown (`withAlts`).
  alts?: Record<string, string>
}

export interface RedactContent {
  target: string
}

export interface ReactContent {
  target: string
  key: string
  on: boolean
}

export interface PinContent {
  target: string
  on: boolean
}

export type MoveContent = Record<string, never>

// How a call went, from the caller: `dur` (seconds from the answer to the end) only for an
// answered call.
export type CallOutcome = 'ended' | 'missed' | 'declined'

export const CALL_OUTCOMES: readonly CallOutcome[] = ['ended', 'missed', 'declined']

export interface CallContent {
  id: string
  video: boolean
  outcome: CallOutcome
  dur?: number
}

export type Content =
  | MsgContent
  | EditContent
  | RedactContent
  | ReactContent
  | PinContent
  | MoveContent
  | CallContent
  | Record<string, unknown>

export const LIMITS = {
  core: 2048,
  content: 16 * 1024,
  body: 4000,
  prev: 10,
  mentions: 20,
  name: 64,
  // Files per message, and the content size a message with files may reach (thumbnails).
  att: 50,
  attContent: 64 * 1024,
  attName: 255,
  attNameBytes: 1024,
  mime: 127,
  thumb: 6 * 1024,
  dims: 100_000,
  // Events shown more than this before they arrived get the "arrived later" marker.
  lateMs: 60_000,
  // A sender's clock may run at most this far ahead.
  futureMs: 5 * 60_000,
  depth: 2 ** 40,
  // The longest call a log row may claim (seconds).
  callDur: 7 * 24 * 60 * 60,
}

export const ID_LEN = 32

export const isEventId = (x: unknown): x is string => bytesOf(x, ID_LEN) !== null

// Older peers hold this content kind as opaque. Read its known fields only at display.
export const removedCardKey = (c: unknown) => (isRecord(c) && isEventId(c.key) ? c.key : null)

// Read this display field at the edge. Other values have no effect on older or newer events.
export const previewHidden = (c: unknown) =>
  isRecord(c) && typeof c.noemb === 'boolean' ? c.noemb : undefined

// Calls are named by 16 random bytes (b64u).
export const CALL_ID_LEN = 16

export const isCallId = (x: unknown): x is string => bytesOf(x, CALL_ID_LEN) !== null

export const contentHash = (c: Content) => {
  const hash = core().contentHash(jsonText(c))
  if (hash === undefined) throw new Error('not canonical')
  return hash
}

export interface Author {
  ik: KeyPair
  dk: KeyPair
}

// ----- Content schemas -----

export const isAttachment = (x: unknown): x is Attachment => core().isAttachment(jsonText(x))

export const readFwdSrc = (fwd: unknown): FwdPlace => answer(core().readFwdSrc(jsonText(fwd)))

// A message forwarding a copy: when it would be too big, it leaves out where the copy is from,
// then the original's event id.
export const fitForward = <T extends { fwd?: Fwd }>(c: T): T =>
  answer(core().fitForward(jsonText(c)))

// Root hashes of the files a message carries, its own and forwarded ones.
export const attsOf = (c: Content | null | undefined): string[] =>
  c ? answer(core().filesOf('msg', jsonText(c))) : []

// The files a delivered copy carries with its original, read without a strike.
export const copyFiles = (c: unknown): Attachment[] => answer(core().copyFiles(jsonText(c)))

// Root hashes of the files an event of `kind` carries: a message's own and forwarded files, and
// a delivered copy's files, which its receiving room serves.
export const filesOf = (kind: string, c: unknown): string[] =>
  answer(core().filesOf(kind, jsonText(c)))

// Any short key is admitted (versions must agree), but only an emoji shows: a chip, a ping, a
// notification. Others are inert.
export const shownReaction = (c: unknown) =>
  isRecord(c) && typeof c.key === 'string' && reactionKey(c.key) !== null

// The content kinds about another event (`target`): edits, redactions, reactions and pins.
export const TARGETED: readonly string[] = [
  'edit',
  'redact',
  'react',
  'pin',
  'unembed',
  ...POLL_EVENTS,
]

export const checkContent = (type: string, c: unknown): c is Content =>
  core().checkContent(type, jsonText(c))

// Messages with files may be larger (names and thumbnails); everything else stays small.
export const contentMax = (c: unknown) => core().contentMax(jsonText(c))

// Drops thumbnails until the content fits, the link previews' first and then the files', each
// from the last one back, and then the previews themselves; null when it still can't.
export const fitContent = <T extends { att?: { thumb?: string }[]; prev?: unknown }>(
  c: T
): T | null => {
  const fit = core().fitContent(jsonText(c))
  return fit === undefined ? null : answer(fit)
}

export const sizeOf = (x: unknown) => core().sizeOf(jsonText(x))
