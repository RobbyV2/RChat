import { sha256 } from '../crypto/hash'
import type { RichEmbed } from '../types'
import { isRecord } from '../bytes'
import { looksLikeEmoji } from '../emoji'
import {
  b64u,
  bytesOf,
  canonical,
  canonicalBytes,
  fromB64u,
  hasKeys,
  utf8,
  isInt,
} from './canonical'
import { blockCount, EMPTY_ROOT } from './hashing'
import { isShortId } from './state'
import { isKeyId, type KeyPair } from './keys'

// The content of room events, as both formats carry it (v1 in DMs, v2 in P2P servers): its types,
// size limits and checks.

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
  reactKey: 32,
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

const chars = (s: string) => Array.from(s).length

export const contentHash = (c: Content) => b64u(sha256(canonicalBytes(c)))

export interface Author {
  ik: KeyPair
  dk: KeyPair
}

// ----- Content schemas -----

const isBody = (x: unknown): x is string => typeof x === 'string' && chars(x) <= LIMITS.body

const isDim = (x: unknown) => x === undefined || (isInt(x, 1) && (x as number) <= LIMITS.dims)

export const isAttachment = (x: unknown): x is Attachment => {
  if (!isRecord(x) || !hasKeys(x, ['h', 'size', 'blocks', 'name', 'mime'])) return false
  const { h, size, blocks, name, mime, spoiler, w, h_px, dur, thumb } = x
  if (thumb !== undefined) {
    const t = typeof thumb === 'string' ? bytesLen(thumb) : null
    if (t === null || t === 0 || t > LIMITS.thumb) return false
  }
  return (
    bytesOf(h, 32) !== null &&
    isInt(size) &&
    // An empty file has exactly one root; any other zero-length claim is refused, so it can
    // never stand for (and block) a real file.
    ((size as number) > 0 || h === EMPTY_ROOT) &&
    isInt(blocks) &&
    blocks === blockCount(size as number) &&
    typeof name === 'string' &&
    name.trim() !== '' &&
    chars(name) <= LIMITS.attName &&
    utf8(name).length <= LIMITS.attNameBytes &&
    typeof mime === 'string' &&
    mime.length <= LIMITS.mime &&
    /^[\x21-\x7e]*$/.test(mime) &&
    (spoiler === undefined || spoiler === true) &&
    isDim(w) &&
    isDim(h_px) &&
    (dur === undefined || isInt(dur))
  )
}

// Decoded length of a b64u string, or null when it isn't one.
const bytesLen = (s: string) => {
  try {
    return fromB64u(s).length
  } catch {
    return null
  }
}

const isAtts = (x: unknown): x is Attachment[] =>
  Array.isArray(x) &&
  x.length > 0 &&
  x.length <= LIMITS.att &&
  x.every(isAttachment) &&
  new Set(x.map(a => a.h)).size === x.length

const isFwd = (x: unknown): x is Fwd =>
  isRecord(x) &&
  hasKeys(x, ['name', 'ts', 'body']) &&
  typeof x.name === 'string' &&
  chars(x.name) <= LIMITS.name &&
  isInt(x.ts) &&
  isBody(x.body) &&
  (x.att === undefined || isAtts(x.att))

const placeName = (x: unknown) =>
  typeof x === 'string' && x.trim() !== '' && chars(x) <= LIMITS.name ? x : null

export const readFwdSrc = (fwd: unknown): FwdPlace => {
  const f: Record<string, unknown> = isRecord(fwd) ? fwd : {}
  const src: Record<string, unknown> = isRecord(f.src) ? f.src : {}
  const dm = src.dm === true
  return {
    ev: isEventId(f.ev) ? f.ev : null,
    dm,
    rn: dm ? null : placeName(src.rn),
    cn: dm ? null : placeName(src.cn),
    ts: isInt(f.ts) ? f.ts : 0,
    body: typeof f.body === 'string' ? f.body : '',
    atts:
      f.att === undefined
        ? []
        : Array.isArray(f.att) && f.att.every(isAttachment)
          ? (f.att as Attachment[])
          : null,
  }
}

// A message forwarding a copy: when it would be too big, it leaves out where the copy is from,
// then the original's event id.
export const fitForward = <T extends { fwd?: Fwd }>(c: T): T => {
  let out = c
  for (const drop of ['src', 'ev'] as const) {
    if (!out.fwd || sizeOf(out) <= contentMax(out)) return out
    const fwd = { ...out.fwd }
    delete fwd[drop]
    out = { ...out, fwd }
  }
  return out
}

// Root hashes of the files a message carries, its own and forwarded ones.
export const attsOf = (c: Content | null | undefined): string[] => {
  if (!c || !('body' in c) || 'target' in c) return []
  const m = c as MsgContent
  return [...new Set([...(m.att ?? []), ...(m.fwd?.att ?? [])].map(a => a.h))]
}

// The files a delivered copy carries with its original, read without a strike.
export const copyFiles = (c: unknown): Attachment[] => (isRecord(c) && isAtts(c.att) ? c.att : [])

// Root hashes of the files an event of `kind` carries: a message's own and forwarded files, and
// a delivered copy's files, which its receiving room serves.
export const filesOf = (kind: string, c: unknown): string[] =>
  kind === 'msg' ? attsOf(c as Content | null) : kind === 'fcopy' ? copyFiles(c).map(a => a.h) : []

const isMentions = (x: unknown): x is string[] =>
  Array.isArray(x) &&
  x.length <= LIMITS.mentions &&
  new Set(x).size === x.length &&
  x.every(isKeyId)

const reactKeyOk = (x: unknown): x is string =>
  typeof x === 'string' && x.length > 0 && utf8(x).length <= LIMITS.reactKey

// Any short key is admitted (versions must agree), but only an emoji shows: a chip, a ping, a
// notification. Others are inert.
export const shownReaction = (c: unknown) =>
  isRecord(c) && typeof c.key === 'string' && looksLikeEmoji(c.key)

// The content kinds about another event (`target`): edits, redactions, reactions and pins.
export const TARGETED: readonly string[] = [
  'edit',
  'redact',
  'react',
  'pin',
  'unembed',
  ...POLL_EVENTS,
]

export const checkContent = (type: string, c: unknown): c is Content => {
  if (!isRecord(c)) return false
  switch (type) {
    case 'msg':
      return (
        hasKeys(c, ['body']) &&
        isBody(c.body) &&
        (c.ch === undefined || isShortId(c.ch)) &&
        (c.everyone === undefined || c.everyone === true) &&
        (c.reply === undefined || isEventId(c.reply)) &&
        (c.thread === undefined || isEventId(c.thread)) &&
        (c.mentions === undefined || isMentions(c.mentions)) &&
        (c.fwd === undefined || isFwd(c.fwd)) &&
        (c.att === undefined || (c.fwd === undefined && isAtts(c.att))) &&
        (c.body.trim() !== '' || c.fwd !== undefined || c.att !== undefined)
      )
    case 'edit':
      return (
        hasKeys(c, ['target', 'body']) &&
        isEventId(c.target) &&
        isBody(c.body) &&
        c.body.trim() !== ''
      )
    case 'redact':
      return isEventId(c.target)
    case 'line_react':
    case 'react':
      return isEventId(c.target) && reactKeyOk(c.key) && typeof c.on === 'boolean'
    case 'pin':
      return isEventId(c.target) && typeof c.on === 'boolean'
    case 'move':
      return true
    case 'call':
      // An outcome a newer version adds is kept and not shown; `dur` is read only for `ended`.
      return (
        isCallId(c.id) &&
        typeof c.video === 'boolean' &&
        isTypeName(c.outcome) &&
        (c.outcome !== 'ended' || (isInt(c.dur) && c.dur <= LIMITS.callDur))
      )
    default:
      // A type this version doesn't know: any object, within the size limit.
      return true
  }
}

// Messages with files may be larger (names and thumbnails); everything else stays small.
export const contentMax = (c: unknown) =>
  isRecord(c) && (Array.isArray(c.att) || (isRecord(c.fwd) && Array.isArray(c.fwd.att)))
    ? LIMITS.attContent
    : LIMITS.content

// Drops thumbnails until the content fits, the link previews' first and then the files', each
// from the last one back, and then the previews themselves; null when it still can't.
export const fitContent = <T extends { att?: { thumb?: string }[]; prev?: unknown }>(
  c: T
): T | null => {
  if (sizeOf(c) <= contentMax(c)) return c
  const out: T = { ...c }
  const over = () => sizeOf(out) > contentMax(out)
  if (Array.isArray(c.prev)) {
    const prev: unknown[] = c.prev.map(p => (isRecord(p) ? { ...p } : p))
    out.prev = prev
    for (let i = prev.length - 1; i >= 0 && over(); i -= 1) {
      const p = prev[i]
      if (isRecord(p)) {
        delete p.thumb
        delete p.w
        delete p.h
      }
    }
    while (prev.length && over()) prev.pop()
    if (!prev.length) delete out.prev
  }
  if (over() && c.att?.length) {
    const att = c.att.map(a => ({ ...a }))
    out.att = att
    for (let i = att.length - 1; i >= 0 && over(); i -= 1) delete att[i].thumb
  }
  return over() ? null : out
}

export const sizeOf = (x: unknown) => {
  try {
    return utf8(canonical(x)).length
  } catch {
    return Infinity
  }
}
