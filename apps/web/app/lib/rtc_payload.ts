import { isRecord } from './bytes'
import { readSources } from './media_watch'
import { pickKeys } from './p2p/canonical'
import { isP2pKeyId } from './sfu/p2p_keys'
import { previewAsked } from './share_preview'
import type { RtcPayload } from './types'

// Hosted sockets, guest calls and encrypted peer sessions carry the same negotiation fields.
// Bound them before retaining a signal, decoding a key or passing anything to WebRTC.
export const SDP_MAX = 100_000
export const CANDIDATE_MAX = 2048

const isSid = (x: unknown): x is string => typeof x === 'string' && /^[0-9a-f]{1,32}$/.test(x)

const shortOrNull = (x: unknown, max: number) =>
  x === undefined || x === null || (typeof x === 'string' && x.length <= max)

const DESC_TYPES = ['offer', 'answer', 'pranswer', 'rollback']

const isDescription = (x: unknown) =>
  isRecord(x) &&
  DESC_TYPES.includes(x.type as string) &&
  (x.sdp === undefined || (typeof x.sdp === 'string' && x.sdp.length <= SDP_MAX))

const isCandidate = (x: unknown) =>
  isRecord(x) &&
  typeof x.candidate === 'string' &&
  x.candidate.length <= CANDIDATE_MAX &&
  shortOrNull(x.sdpMid, 64) &&
  (x.sdpMLineIndex === undefined ||
    x.sdpMLineIndex === null ||
    (Number.isSafeInteger(x.sdpMLineIndex) &&
      (x.sdpMLineIndex as number) >= 0 &&
      (x.sdpMLineIndex as number) < 64)) &&
  shortOrNull(x.usernameFragment, 256)

// A call's frame key (rtc.ts `fk`): its id and its 32-byte secret in base64url.
const isFrameKey = (x: unknown) =>
  isRecord(x) && isP2pKeyId(x.id) && typeof x.k === 'string' && /^[A-Za-z0-9_-]{43}$/.test(x.k)

const FLAGS = ['muted', 'cam', 'screen', 'restart']
const PAYLOAD_KEYS = [
  'description',
  'candidate',
  ...FLAGS,
  'sid',
  'rsid',
  'sources',
  'watch',
  'preview',
  'fk',
]

// A negotiation payload: the fields rtc.ts knows, checked and copied; any others are dropped.
export const readPayload = (x: unknown): RtcPayload | null => {
  if (!isRecord(x)) return null
  const sources = x.sources === undefined ? undefined : readSources(x.sources)
  const watch = x.watch === undefined ? undefined : readSources(x.watch)
  if (
    (x.description !== undefined && !isDescription(x.description)) ||
    (x.candidate !== undefined && !isCandidate(x.candidate)) ||
    !FLAGS.every(k => x[k] === undefined || typeof x[k] === 'boolean') ||
    sources === null ||
    watch === null ||
    (x.preview !== undefined && previewAsked(x.preview) === null) ||
    (x.sid !== undefined && !isSid(x.sid)) ||
    (x.rsid !== undefined && !isSid(x.rsid)) ||
    (x.fk !== undefined && !isFrameKey(x.fk))
  )
    return null
  const p = pickKeys<RtcPayload>(x, PAYLOAD_KEYS)
  if (sources) p.sources = sources
  if (watch) p.watch = watch
  if (isRecord(x.fk)) p.fk = pickKeys(x.fk, ['id', 'k'])
  if (isRecord(x.description)) p.description = pickKeys(x.description, ['type', 'sdp'])
  if (isRecord(x.candidate))
    p.candidate = pickKeys(x.candidate, [
      'candidate',
      'sdpMid',
      'sdpMLineIndex',
      'usernameFragment',
    ])
  return p
}
