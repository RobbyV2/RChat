// What the two devices of a move say to each other over their sealed channel. A message is
// either a control frame (Protobuf or legacy JSON) or a run of bytes of the part being sent.
// Both control formats use the same schema. Unknown kinds and fields are ignored, while a
// malformed known frame ends the move.
import { decode, encodeBody } from '../api/protobuf'
import { originOf, validIdentityId } from '../client/book'
import { accountUsername } from '../qualified'
import { arr, bool, choice, int, obj, opt, parseJson, str, tagged, type Infer } from '../schema'

const NAME = { max: 256 }
export const moveOrigin = str({ max: 512 }).refine(
  value => originOf(value) === value,
  'a site origin'
)
const username = str(NAME).refine(value => accountUsername(value) === value, 'an account name')
const local = str({ max: 64 }).refine(validIdentityId, 'an identity slot')
const uniqueSlots = (values: { local: string }[]) =>
  new Set(values.map(v => v.local)).size === values.length
const uniqueAccounts = (values: { origin: string; username: string }[]) =>
  new Set(values.map(v => accountPart(v.origin, v.username))).size === values.length

const ID = { max: 1024 }

const identity = obj({
  local,
  name: str(NAME),
  ik: str({ max: 128 }),
  // Bytes of the files this identity holds, sent only when the person chose to.
  filesBytes: int({ min: 0 }),
})
export type ManifestIdentity = Infer<typeof identity>

const account = obj({
  origin: moveOrigin,
  username,
  display: opt(str(NAME)),
  // Whether the account's settings come along.
  settings: bool,
  identities: arr(identity, { max: 8 }).refine(uniqueSlots, 'distinct identity slots'),
})
export type ManifestAccount = Infer<typeof account>

const instance = obj({
  origin: moveOrigin,
  id: str(NAME),
  name: str(NAME),
  guest: bool,
})
export type ManifestInstance = Infer<typeof instance>

export const HOW = ['new', 'merge', 'replace', 'add', 'skip'] as const
export type How = (typeof HOW)[number]

const planned = obj({
  origin: moveOrigin,
  username,
  // Whether the new device wants a sign-in grant: no when it is signed in already or refuses.
  signIn: bool,
  // Why not, when the new device leaves the account out.
  refused: opt(str(NAME)),
  settings: bool,
  identities: arr(obj({ local, how: choice(...HOW) }), { max: 8 }).refine(
    uniqueSlots,
    'distinct identity slots'
  ),
})
export type PlannedAccount = Infer<typeof planned>

export const PART_KINDS = ['config', 'dump', 'files'] as const
export type PartKind = (typeof PART_KINDS)[number]

export const RESULTS = ['done', 'already', 'refused', 'skipped'] as const
export type ResultState = (typeof RESULTS)[number]

export const APPROVALS = ['approved', 'mismatch', 'not_pending', 'skipped'] as const
export type Approval = (typeof APPROVALS)[number]

const frame = tagged('kind', {
  manifest: obj({
    id: str({ max: 64 }),
    instances: arr(instance, { max: 64 }),
    accounts: arr(account, { max: 50 }).refine(uniqueAccounts, 'distinct accounts'),
    files: bool,
    pad: opt(str({ max: 4096 })),
  }),
  plan: obj({
    id: str({ max: 64 }),
    accounts: arr(planned, { max: 50 }).refine(uniqueAccounts, 'distinct accounts'),
    // Parts the new device already applied, for a move picked up again.
    done: arr(str(ID), { max: 1024 }),
  }),
  account: obj({ part: str(ID), id: str({ max: 64 }), grant: str({ max: 256 }) }),
  part: obj({
    part: str(ID),
    what: choice(...PART_KINDS),
    // The part's bytes; for files, the bytes of the files themselves (their frames add more).
    size: int({ min: 0 }),
    // The header of a files part: which data the files belong to, and the salt of their key.
    head: opt(obj({ id: str({ max: 64 }), salt: str({ max: 64 }) })),
  }),
  end: obj({ part: str(ID) }),
  result: obj({
    part: str(ID),
    state: choice(...RESULTS),
    reason: opt(str({ max: 256 })),
    // Only a successful grant redemption can request encryption approval.
    ask: opt(str({ max: 512 })),
  }),
  approved: obj({ part: str(ID), state: choice(...APPROVALS) }),
  pause: obj({}),
  resume: obj({}),
  abort: obj({ reason: opt(str({ max: 256 })) }),
  done: obj({}),
})
export type Frame = Infer<typeof frame>
export type Manifest = Extract<Frame, { kind: 'manifest' }>
export type Plan = Extract<Frame, { kind: 'plan' }>

export const MANIFEST_MAX = 1024 * 1024
const PAD_TO = 4096
const CONTROL = 0
const DATA = 1
// The high bit marks a Protobuf control or link note. DATA always stays raw.
export const PROTOBUF = 0x80
const LENGTH_BYTES = 4

export type Message =
  | { is: 'frame'; frame: Frame }
  | { is: 'data'; bytes: Uint8Array }
  // A kind from a newer build: ignored.
  | { is: 'unknown' }
  | { is: 'malformed' }

const enc = new TextEncoder()
const dec = new TextDecoder()

const sizeOf = (length: number, kind: Frame['kind']) =>
  kind === 'manifest' ? Math.ceil(length / PAD_TO) * PAD_TO : length

// Saved offers and plans keep their existing encoding. Only a live peer that advertised
// support in its sealed hello gets Protobuf.
export const encodeFrame = (f: Frame, protobuf = false): Uint8Array => {
  const binary = protobuf ? encodeBody(f) : null
  if (binary && LENGTH_BYTES + binary.length <= MANIFEST_MAX) {
    // Count the Document bytes separately from the manifest's zero padding.
    const out = new Uint8Array(1 + sizeOf(LENGTH_BYTES + binary.length, f.kind))
    out[0] = CONTROL | PROTOBUF
    new DataView(out.buffer).setUint32(1, binary.length)
    out.set(binary, 1 + LENGTH_BYTES)
    return out
  }
  const body = enc.encode(JSON.stringify(f))
  // JSON whitespace pads the encoded bytes, including multibyte names.
  const size = sizeOf(body.length, f.kind)
  const out = new Uint8Array(1 + size)
  if (size > body.length) out.fill(0x20, 1 + body.length)
  out[0] = CONTROL
  out.set(body, 1)
  return out
}

export const encodeData = (bytes: Uint8Array): Uint8Array => {
  const out = new Uint8Array(1 + bytes.length)
  out[0] = DATA
  out.set(bytes, 1)
  return out
}

const readBinary = (body: Uint8Array) => {
  if (body.length < LENGTH_BYTES) return null
  const end = LENGTH_BYTES + new DataView(body.buffer, body.byteOffset, LENGTH_BYTES).getUint32(0)
  if (end > body.length || body.subarray(end).some(b => b !== 0)) return null
  try {
    const read = frame.parse(decode(body.subarray(LENGTH_BYTES, end), false, MANIFEST_MAX))
    if (read.ok && body.length !== sizeOf(end, read.value.kind)) return null
    return read
  } catch {
    return null
  }
}

export const decodeMessage = (message: Uint8Array): Message => {
  if (message.length === 0) return { is: 'malformed' }
  if (message[0] === DATA) return { is: 'data', bytes: message.subarray(1) }
  if (message[0] !== CONTROL && message[0] !== (CONTROL | PROTOBUF)) return { is: 'unknown' }
  if (message.length > MANIFEST_MAX + 1) return { is: 'malformed' }
  const body = message.subarray(1)
  const read = message[0] === CONTROL ? parseJson(dec.decode(body), frame) : readBinary(body)
  if (!read) return { is: 'malformed' }
  if (read.ok) return { is: 'frame', frame: read.value }
  return read.unknown ? { is: 'unknown' } : { is: 'malformed' }
}

export const accountPart = (origin: string, username: string) => `account\n${origin}\n${username}`
export const configPart = (origin: string, username: string) => `config\n${origin}\n${username}`
export const dumpPart = (origin: string, username: string, local: string) =>
  `dump\n${origin}\n${username}\n${local}`
export const filesPart = (origin: string, username: string, local: string) =>
  `files\n${origin}\n${username}\n${local}`
