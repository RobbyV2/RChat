// The envelope all encrypted content travels in: its bytes, its keys, its padding, the checks a
// device runs when it opens one, and the marks it shows.

import { hmac } from '../crypto/hash'
import { hkdfExpand } from '../crypto/kdf'
import { int, jsonObject, jsonOr, lit, merged, obj, str } from '../schema'
import { b64u, cat, hex, lp, opaque, readOpaque, u32, u64, u8, unb64u, unhex, utf8 } from './bytes'
import type { Pad } from './notices'
import { SIG_LEN, sigLenOf, verifyLeaf } from './profile'

// 1 message, 2 edit, 3 react, 4 vote, 5 poll close.
export type Row = 1 | 2 | 3 | 4 | 5
export type Scope = `c:${number}` | `d:${number}`

// The place a ciphertext is bound to.
export interface AadFields {
  // The group id, in hex.
  group: string
  epoch: number
  leaf: number
  // 0, or a disappearing timer in seconds.
  timer: number
  // The timer's window the content was sealed in; 0 without a timer.
  window: number
  row: Row
  scope: Scope
  // 0 when none.
  threadRoot: number
  // 0 for a new message, else the message the row is about.
  target: number
}

export interface Inner {
  v: 1
  k: string
  id: string
  // When the sender made it, in milliseconds.
  ts: number
  from: { u: string; d: string }
  exp: number
  fk: string
  [field: string]: unknown
}

// The most bytes a padded plaintext holds.
export const ENVELOPE_MAX = 65_536

const TAG_LEN = 16
const FIVE_MINUTES = 300

const group = (id: string) => {
  const b = unhex(id)
  if (!b) throw new RangeError('Invalid group')
  return b
}

export const aadBytes = (f: AadFields) =>
  cat(
    opaque(utf8('rchat envelope v1')),
    opaque(group(f.group)),
    u64(f.epoch),
    u32(f.leaf),
    u32(f.timer),
    u32(f.window),
    u8(f.row),
    opaque(utf8(f.scope)),
    u64(f.threadRoot),
    u64(f.target)
  )

// The secret of one channel or DM under an epoch's content secret or a timer window key.
export const scopeSecret = (root: Uint8Array, scope: Scope) =>
  hkdfExpand('sha256', root, cat(lp('rchat scope v1'), lp(scope)), 32)

// The AES-256-GCM key of one sender in a scope.
export const contentKey = (secret: Uint8Array, leaf: number) =>
  hkdfExpand('sha256', secret, cat(lp('rchat content key v1'), u32(leaf)), 32)

// What the sending device signs.
export const sigInput = (aad: Uint8Array, inner: Uint8Array) =>
  cat(lp('rchat envelope sig v1'), aad, inner)

const BUCKETS: Record<Exclude<Pad, 'off'>, readonly number[]> = {
  standard: [256, 1_024, 4_096, 16_384, 65_536],
  large: [4_096, 16_384, 65_536],
}

// The size a plaintext of `len` bytes is padded to; null when it passes the most an envelope holds.
export const bucket = (pad: Pad, len: number): number | null => {
  if (pad !== 'off') return BUCKETS[pad].find(size => len <= size) ?? null
  const size = Math.ceil(len / 16) * 16
  return size <= ENVELOPE_MAX ? size : null
}

const plainLen = (inner: number, sigLen = SIG_LEN) => 4 + inner + sigLen

// The padded bytes that are encrypted; null when they pass the most an envelope holds.
export const plaintext = (inner: Uint8Array, sig: Uint8Array, pad: Pad): Uint8Array | null => {
  const size = bucket(pad, plainLen(inner.length, sig.length))
  if (size === null || sig.length !== SIG_LEN) return null
  const out = new Uint8Array(size)
  out.set(cat(u32(inner.length), inner, sig))
  return out
}

const SURROGATES = /[\uD800-\uDBFF][\uDC00-\uDFFF]|[\uD800-\uDFFF]/g
// eslint-disable-next-line no-control-regex
const CONTROLS = /[\u0000-\u0008\u000B-\u001F]/g

// Text as it is sealed: control characters other than tab and newline are dropped, and half a
// surrogate pair becomes U+FFFD.
export const cleanText = (text: string) =>
  text.replace(CONTROLS, '').replace(SURROGATES, s => (s.length === 2 ? s : '\uFFFD'))

const innerBytes = (inner: Inner) => utf8(JSON.stringify(inner))

// Whether `inner` and its signature fit an envelope.
export const encodedFits = (inner: Inner, pad: Pad) =>
  bucket(pad, plainLen(innerBytes(inner).length)) !== null

// The commitment sent in the clear with content: lowercase hex.
export const frankOf = (fk: Uint8Array, aad: Uint8Array, inner: Uint8Array) =>
  hex(hmac('sha512', fk, cat(lp('rchat frank v2'), aad, inner)))

function matchesFrank(stored: string, fk: Uint8Array, aad: Uint8Array, inner: Uint8Array) {
  if (stored.length === 64)
    return stored === hex(hmac('sha256', fk, cat(lp('rchat frank v1'), aad, inner)))
  return stored.length === 128 && stored === frankOf(fk, aad, inner)
}

export interface Header {
  group: string
  epoch: number
  leaf: number
  timer: number
  window: number
  nonce: Uint8Array
  ciphertext: Uint8Array
}

export const encodeEnvelope = (h: Header) =>
  cat(
    u8(1),
    opaque(group(h.group)),
    u64(h.epoch),
    u32(h.leaf),
    u32(h.timer),
    u32(h.window),
    h.nonce,
    opaque(h.ciphertext)
  )

// Reads envelope bytes; null when they are not an envelope.
export const decodeEnvelope = (b: Uint8Array): Header | null => {
  if (b[0] !== 1) return null
  const id = readOpaque(b, 1)
  if (!id || b.length < id.end + 32) return null
  const view = new DataView(b.buffer, b.byteOffset + id.end, 32)
  const epoch = view.getBigUint64(0)
  const ct = readOpaque(b, id.end + 32)
  if (!ct || ct.end !== b.length || epoch > BigInt(Number.MAX_SAFE_INTEGER)) return null
  const header = {
    group: hex(id.bytes),
    epoch: Number(epoch),
    leaf: view.getUint32(8),
    timer: view.getUint32(12),
    window: view.getUint32(16),
    nonce: b.slice(id.end + 20, id.end + 32),
    ciphertext: ct.bytes,
  }
  const sized = ct.bytes.length >= TAG_LEN && ct.bytes.length <= ENVELOPE_MAX + TAG_LEN
  return sized && (header.timer !== 0 || header.window === 0) ? header : null
}

const aes = (key: Uint8Array, use: 'encrypt' | 'decrypt') =>
  crypto.subtle.importKey('raw', new Uint8Array(key), 'AES-GCM', false, [use])

const gcm = (nonce: Uint8Array, aad: Uint8Array) => ({
  name: 'AES-GCM',
  iv: new Uint8Array(nonce),
  additionalData: new Uint8Array(aad),
})

const keyFor = (root: Uint8Array, f: AadFields) => contentKey(scopeSecret(root, f.scope), f.leaf)

// Seals `inner` for its place under a fresh random nonce. `root` is the epoch's content secret,
// or the window key of the timer in `f`. Null when the content does not fit an envelope.
// `random` is the randomness source; tests pass a fixed one.
export const seal = async (o: {
  root: Uint8Array
  f: AadFields
  inner: Inner
  sign: (m: Uint8Array) => Promise<Uint8Array>
  pad: Pad
  random?: (n: number) => Uint8Array
}): Promise<{ env: string; frank: string } | null> => {
  const fk = unb64u(o.inner.fk)
  if (!fk || fk.length !== 32 || o.inner.exp !== o.f.timer) return null
  const aad = aadBytes(o.f)
  const inner = innerBytes(o.inner)
  if (bucket(o.pad, plainLen(inner.length)) === null) return null
  const plain = plaintext(inner, await o.sign(sigInput(aad, inner)), o.pad)
  if (!plain) return null
  const nonce = (o.random ?? (n => crypto.getRandomValues(new Uint8Array(n))))(12)
  if (nonce.length !== 12) return null
  const key = await aes(keyFor(o.root, o.f), 'encrypt')
  const ciphertext = new Uint8Array(
    await crypto.subtle.encrypt(gcm(nonce, aad), key, new Uint8Array(plain))
  )
  const { group, epoch, leaf, timer, window } = o.f
  return {
    env: b64u(encodeEnvelope({ group, epoch, leaf, timer, window, nonce, ciphertext })),
    frank: frankOf(fk, aad, inner),
  }
}

const innerSchema = obj({
  v: lit(1),
  k: str(),
  id: str(),
  ts: int({ min: 0 }),
  from: obj({ u: str(), d: str() }),
  exp: int({ min: 0, max: 0xffffffff }),
  fk: str(),
})

const decoder = new TextDecoder('utf-8', { fatal: true })

// Reads the fields every inner payload has, keeping the others as they are.
export const parseInner = (bytes: Uint8Array): Inner | null => {
  let text: string
  try {
    text = decoder.decode(bytes)
  } catch {
    return null
  }
  return jsonOr(text, merged<Inner>(jsonObject, innerSchema), null)
}

// What an envelope opened to: the inner payload, its bytes as signed, the signature and the AAD
// it was signed with (a forward carries them, a report reveals them).
export interface SignedInner {
  inner: Inner
  raw: Uint8Array
  sig: Uint8Array
  aad: Uint8Array
}

export type Opened =
  | ({ ok: true } & SignedInner)
  // Signed by `signer`, but naming another account or device as its sender.
  | ({ ok: false; reason: 'sender' } & SignedInner)
  | { ok: false; reason: 'group' | 'epoch' | 'decrypt' | 'signature' | 'frank' | 'timer' }

// Opens an envelope stored in the place `f`, checking it against the device that holds its leaf.
export const open = async (o: {
  root: Uint8Array
  env: string
  f: AadFields
  frank: string
  signer: { pub: Uint8Array; username: string; device: string }
}): Promise<Opened> => {
  const bytes = unb64u(o.env)
  const header = bytes && decodeEnvelope(bytes)
  if (!header || header.group !== o.f.group) return { ok: false, reason: 'group' }
  if (header.epoch !== o.f.epoch) return { ok: false, reason: 'epoch' }
  const fail = { ok: false, reason: 'decrypt' } as const
  if (header.leaf !== o.f.leaf || header.timer !== o.f.timer || header.window !== o.f.window)
    return fail
  const aad = aadBytes(o.f)
  let plain: Uint8Array
  try {
    const key = await aes(keyFor(o.root, o.f), 'decrypt')
    plain = new Uint8Array(
      await crypto.subtle.decrypt(gcm(header.nonce, aad), key, new Uint8Array(header.ciphertext))
    )
  } catch {
    return fail
  }
  if (plain.length < 4) return fail
  const len = new DataView(plain.buffer, plain.byteOffset, 4).getUint32(0)
  const end = plainLen(len, sigLenOf(o.signer.pub))
  if (plain.length < end || plain.subarray(end).some(b => b !== 0)) return fail
  const raw = plain.subarray(4, 4 + len)
  const sig = plain.slice(4 + len, end)
  const inner = parseInner(raw)
  if (!inner) return fail
  if (!verifyLeaf(o.signer.pub, sigInput(aad, raw), sig)) return { ok: false, reason: 'signature' }
  const fk = unb64u(inner.fk)
  if (!fk || fk.length !== 32 || !matchesFrank(o.frank, fk, aad, raw))
    return { ok: false, reason: 'frank' }
  if (inner.exp !== header.timer) return { ok: false, reason: 'timer' }
  const signedAs = { inner, raw: raw.slice(), sig, aad }
  if (inner.from.u !== o.signer.username || inner.from.d !== o.signer.device)
    return { ok: false, reason: 'sender', ...signedAs }
  return { ok: true, ...signedAs }
}

// What a device saw of each epoch, keyed `${group}:${epoch}`: the highest message id when the
// epoch ended, and the server time of the commit that ended it, in seconds.
export interface Seen {
  highestIdAtEnd: Map<string, number>
  epochEnds: Map<string, number>
}

export type Mark = 'late' | 'replay' | 'time' | 'unexplained_ping'

const texts = (x: unknown) =>
  Array.isArray(x) ? x.filter((m): m is string => typeof m === 'string') : []

// The marks a stored row shows beside its opened content. `created_at` is the server's time in
// seconds; `firstIdByInnerId` names the lowest row id seen for each inner id of the group.
export const marks = (
  row: {
    id: number
    group: string
    epoch: number
    created_at: number
    mentions: string[]
    reply_to: number | null
  },
  inner: Inner,
  seen: Seen,
  firstIdByInnerId: Map<string, number>
): Mark[] => {
  const out: Mark[] = []
  const key = `${row.group}:${row.epoch}`
  const highest = seen.highestIdAtEnd.get(key)
  const end = seen.epochEnds.get(key)
  const after = highest !== undefined && row.id > highest
  const past = end !== undefined && row.created_at > end + FIVE_MINUTES
  if (after || past) out.push('late')
  const first = firstIdByInnerId.get(inner.id)
  if (first !== undefined && first < row.id) out.push('replay')
  if (Math.abs(inner.ts - row.created_at * 1000) > FIVE_MINUTES * 1000) out.push('time')
  const meant = new Set(texts(inner.mentions))
  const reply = typeof inner.reply_to === 'number' ? inner.reply_to : null
  const stray = row.mentions.some(m => !meant.has(m))
  if (stray || (row.reply_to !== null && row.reply_to !== reply)) out.push('unexplained_ping')
  return out
}
