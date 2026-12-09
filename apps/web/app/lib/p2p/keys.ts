import { sha256 } from '../crypto/hash'
import {
  classical,
  keyOk,
  pinned,
  signer,
  verify as verifyStrict,
  verifyCofactored,
  verifyUnder,
} from '../crypto/sig'
import { SUITE, isRefused, suiteOf } from '../crypto/suite'
import { isRecord } from '../bytes'
import {
  b64u,
  bytesOf,
  canonicalBytes,
  concat,
  fromB64u,
  nfc,
  randomBytes,
  utf8,
  isInt,
} from './canonical'

// Identity key (IK): the long-term "who"; its id is the base64url public key (43 chars).
// Device key (DK): one per browser profile; it runs handshakes and signs events. The IK
// certifies each DK. Every signature covers a domain tag plus the canonical JSON of the record,
// so a signature made for one kind of record never verifies as another.

export const TAG = {
  cert: 'rchat-p2p-cert1\0',
  revoke: 'rchat-p2p-revoke1\0',
  profile: 'rchat-p2p-profile1\0',
  succession: 'rchat-p2p-succ1\0',
  peer: 'rchat-p2p-peer\0',
  bind: 'rchat-p2p-bind1\0',
  offer: 'rchat-p2p-offer1\0',
  hcert: 'rchat-p2p-hcert1\0',
  join: 'rchat-peerjs-join1\0',
} as const

export interface KeyPair {
  sk: Uint8Array
  pk: Uint8Array
}

// Identity and device keys of these records are Ed25519 keys under the classical suite: a
// 32-byte seed, a 32-byte public key and 64-byte signatures, without a suite id on the wire.
const signedBy = <T>(sk: Uint8Array, use: (key: ReturnType<typeof signer>) => T): T => {
  const key = signer(SUITE.c1, sk)
  try {
    return use(key)
  } finally {
    key.free()
  }
}

export const publicOf = (sk: Uint8Array): Uint8Array =>
  signedBy(sk, key => key.publicKey().slice(1))

export const newKeyPair = (): KeyPair => {
  const sk = randomBytes(32)
  return { sk, pk: publicOf(sk) }
}

export const keyId = (pk: Uint8Array) => b64u(pk)

// A public key must be a canonical encoding of a point outside the small-order subgroup: a
// small-order key "signs" for anyone.
const strongKey = (pk: Uint8Array) => pk.length === 32 && keyOk(classical(pk))

export const keyBytes = (id: unknown) => {
  const b = bytesOf(id, 32)
  return b && strongKey(b) ? b : null
}

export const isKeyId = (id: unknown): id is string => keyBytes(id) !== null

const SIG_LEN = 64

export const sign = (sk: Uint8Array, msg: Uint8Array): Uint8Array =>
  signedBy(sk, key => key.sign(msg).slice(1))

export const signTagged = (sk: Uint8Array, tag: string, body: unknown) =>
  b64u(sign(sk, concat(utf8(tag), canonicalBytes(body))))

// The cofactored check: canonical encodings, no small-order key, s below the group order and
// [8](sB - R - kA) = 0. Every replica of a room gives one answer for an event under it.
export const verify = (pk: Uint8Array, msg: Uint8Array, sig: Uint8Array) =>
  sig.length === SIG_LEN &&
  pk.length === 32 &&
  verifyCofactored(classical(pk), msg, classical(sig)).ok

export const verifyTagged = (pk: string, tag: string, body: unknown, sig: unknown) => {
  const key = keyBytes(pk)
  const s = bytesOf(sig, SIG_LEN)
  return !!key && !!s && verify(key, concat(utf8(tag), canonicalBytes(body)), s)
}

// RFC 8032 as the instance checks it: canonical encodings, no small-order key or R, s below the
// group order, and sB = R + kA without the cofactor. Only for the records the instance also
// verifies (creation and chain records, bind2 proofs), so both give one answer; every other
// signature takes the cofactored check, so replicas of one server never disagree.
export const verifyTaggedStrict = (pk: string, tag: string, body: unknown, sig: unknown) => {
  const key = keyBytes(pk)
  const s = bytesOf(sig, SIG_LEN)
  return (
    !!key &&
    !!s &&
    verifyStrict(classical(key), concat(utf8(tag), canonicalBytes(body)), classical(s)).ok
  )
}

// Exactly these keys (optional ones may be missing), so unsigned extras can't ride along.
const onlyKeys = (x: Record<string, unknown>, required: string[], optional: string[] = []) =>
  required.every(k => k in x) &&
  Object.keys(x).every(k => required.includes(k) || optional.includes(k))

export const LABEL_MAX = 64
export const NAME_MAX = 32

// ----- Device certificate -----

export interface Cert {
  v: 1
  ik: string
  dk: string
  created: number
  label: string
  sig: string
}

export const certBody = ({ v, ik, dk, created, label }: Cert) => ({ v, ik, dk, created, label })

export const signCert = (ik: KeyPair, dk: Uint8Array, created: number, label: string): Cert => {
  const body = {
    v: 1 as const,
    ik: keyId(ik.pk),
    dk: keyId(dk),
    created,
    label: nfc(label).slice(0, LABEL_MAX),
  }
  return { ...body, sig: signTagged(ik.sk, TAG.cert, body) }
}

export const isCert = (x: unknown): x is Cert => {
  if (!isRecord(x) || !onlyKeys(x, ['v', 'ik', 'dk', 'created', 'label', 'sig'])) return false
  const { v, ik, dk, created, label } = x
  return (
    v === 1 &&
    isKeyId(ik) &&
    isKeyId(dk) &&
    isInt(created) &&
    typeof label === 'string' &&
    label.length <= LABEL_MAX
  )
}

export const verifyCert = (x: unknown, ik?: string): x is Cert => {
  if (!isCert(x) || (ik !== undefined && x.ik !== ik)) return false
  try {
    return verifyTagged(x.ik, TAG.cert, certBody(x), x.sig)
  } catch {
    return false
  }
}

// ----- Hybrid keys -----

// Every identity and device key also has a hybrid key (Ed25519 and ML-DSA-65): the hybrid key of
// the same seed, which holds the same Ed25519 key, so ids stay what they are. An identity's
// upgrade statement binds its hybrid key to its id; a hybrid device certificate, signed by the
// identity's hybrid key, binds a device's hybrid key to the device. A peer that has met the
// statement takes only hybrid proofs from that identity from then on.

export const UPGRADE_CONTEXT = 'rchat-p2p-upgrade1\0'

const hybridSigned = <T>(sk: Uint8Array, use: (key: ReturnType<typeof signer>) => T): T => {
  const key = signer(SUITE.h1, sk)
  try {
    return use(key)
  } finally {
    key.free()
  }
}

// The hybrid key of a seed, with its suite id.
export const hybridPublicOf = (sk: Uint8Array) => hybridSigned(sk, key => key.publicKey())

// A hybrid signature with the key of seed `sk`, with its suite id.
export const hybridSign = (sk: Uint8Array, msg: Uint8Array) =>
  hybridSigned(sk, key => key.sign(msg))

// Base64url text as bytes, of any length; null when it is not base64url.
const anyBytes = (text: string) => {
  try {
    return fromB64u(text)
  } catch {
    return null
  }
}

// The statement that moves identity `ik` to its hybrid key.
export const upgradeStatement = (ik: KeyPair) => pinned.statement(utf8(UPGRADE_CONTEXT), ik.sk)

export interface Hcert {
  v: 1
  ik: string
  dk: string
  // The device's hybrid key, with its suite id.
  dkh: string
  sig: string
}

const hcertBody = ({ v, ik, dk, dkh }: Hcert) => ({ v, ik, dk, dkh })

export const signHcert = (ik: KeyPair, dk: KeyPair): Hcert => {
  const body = {
    v: 1 as const,
    ik: keyId(ik.pk),
    dk: keyId(dk.pk),
    dkh: b64u(hybridPublicOf(dk.sk)),
  }
  return { ...body, sig: b64u(hybridSign(ik.sk, concat(utf8(TAG.hcert), canonicalBytes(body)))) }
}

const isHcert = (x: unknown): x is Hcert =>
  isRecord(x) &&
  onlyKeys(x, ['v', 'ik', 'dk', 'dkh', 'sig']) &&
  x.v === 1 &&
  isKeyId(x.ik) &&
  isKeyId(x.dk) &&
  typeof x.dkh === 'string' &&
  typeof x.sig === 'string'

export interface HybridProof {
  // The identity's key as a peer pins it: its hybrid key, with its suite id.
  pin: Uint8Array
  // The device's hybrid key, with its suite id.
  dkh: Uint8Array
}

// What a statement and a hybrid device certificate prove about device `dk` of identity `ik`: the
// identity's hybrid key and the device's. Null when either fails.
export const verifyHybrid = (
  ik: string,
  dk: string,
  statement: Uint8Array,
  hcert: unknown
): HybridProof | null => {
  const name = keyBytes(ik)
  if (!name || !isHcert(hcert) || hcert.ik !== ik || hcert.dk !== dk) return null
  const pin = pinned.upgrade(classical(name), utf8(UPGRADE_CONTEXT), statement)
  if (isRefused(pin)) return null
  const dkh = anyBytes(hcert.dkh)
  const sig = anyBytes(hcert.sig)
  const named = keyBytes(dk)
  if (!dkh || !sig || !named || dkh[0] !== SUITE.h1 || !keyOk(dkh)) return null
  if (!dkh.subarray(1, 33).every((b, i) => b === named[i])) return null
  const signed = pinned.verify(pin, concat(utf8(TAG.hcert), canonicalBytes(hcertBody(hcert))), sig)
  return signed.ok ? { pin, dkh } : null
}

// A hybrid signature by a device's hybrid key.
export const verifyHybridSig = (dkh: Uint8Array, msg: Uint8Array, sig: Uint8Array) =>
  verifyUnder(SUITE.h1, dkh, msg, sig).ok

// One signature check, as a batch carries it to wherever it runs (verify_pool.ts): an Ed25519
// key, or a hybrid key with its suite id.
export interface SigJob {
  kind: 'ed25519' | 'h1'
  key: Uint8Array
  msg: Uint8Array
  sig: Uint8Array
}

export const runSigJob = (j: SigJob): boolean => {
  try {
    return j.kind === 'ed25519' ? verify(j.key, j.msg, j.sig) : verifyHybridSig(j.key, j.msg, j.sig)
  } catch {
    return false
  }
}

// An identity's hybrid key as text and its digest (`pinDigest`), made once per identity key.
const madeTexts = new Map<string, { h: string; d: string }>()
export const identityTexts = (ik: KeyPair) => {
  const id = keyId(ik.pk)
  let made = madeTexts.get(id)
  if (!made) {
    const key = hybridPublicOf(ik.sk)
    made = { h: b64u(key), d: pinDigest(key) }
    if (madeTexts.size >= 64) madeTexts.clear()
    madeTexts.set(id, made)
  }
  return made
}

// The digest a peer keeps of an identity's pinned hybrid key.
export const pinDigest = (pin: Uint8Array) => b64u(sha256(pin))

// The digest of a hybrid key given as text (`pinDigest` of its bytes).
const keyDigests = new Map<string, string>()
export const keyDigest = (keyh: string) => {
  let d = keyDigests.get(keyh)
  if (d === undefined) {
    d = pinDigest(fromB64u(keyh))
    if (keyDigests.size >= 256) keyDigests.clear()
    keyDigests.set(keyh, d)
  }
  return d
}

// The hybrid key of a seed as records carry it: base64url, with its suite id.
export const hybridText = (sk: Uint8Array) => b64u(hybridPublicOf(sk))

// Base64url text in its one encoding, as bytes.
const exactBytes = (x: unknown) => {
  if (typeof x !== 'string') return null
  const b = anyBytes(x)
  return b && b64u(b) === x ? b : null
}

// `keyh` as the hybrid key of id `id`: a valid hybrid key that holds the Ed25519 key the id
// names. Null otherwise.
export const hybridKeyOf = (id: unknown, keyh: unknown): Uint8Array | null => {
  const named = keyBytes(id)
  const key = exactBytes(keyh)
  if (!named || !key || key[0] !== SUITE.h1 || !keyOk(key)) return null
  return key.subarray(1, 33).every((b, i) => b === named[i]) ? key : null
}

export const isHybridOf = (id: unknown, keyh: unknown): keyh is string =>
  hybridKeyOf(id, keyh) !== null

// A hybrid signature in base64url, with its suite id and its suite's length.
export const isHybridSig = (x: unknown): x is string => {
  const b = exactBytes(x)
  const suite = b && b[0] === SUITE.h1 ? suiteOf(b) : null
  return !!suite && b!.length === 1 + suite.signature
}

export const hybridSignTagged = (sk: Uint8Array, tag: string, body: unknown) =>
  b64u(hybridSign(sk, concat(utf8(tag), canonicalBytes(body))))

// A hybrid signature by `keyh` (a key a record or chain carries) over a tag and a record body.
export const verifyHybridTagged = (keyh: string, tag: string, body: unknown, sig: unknown) => {
  const key = exactBytes(keyh)
  const s = isHybridSig(sig) ? exactBytes(sig) : null
  return !!key && !!s && verifyUnder(SUITE.h1, key, concat(utf8(tag), canonicalBytes(body)), s).ok
}

// ----- Device revocation -----

export interface Revocation {
  v: 1
  ik: string
  dk: string
  revoked_at: number
  successor?: string
  sig: string
}

const revocationBody = ({ v, ik, dk, revoked_at, successor }: Revocation) =>
  successor === undefined ? { v, ik, dk, revoked_at } : { v, ik, dk, revoked_at, successor }

export const signRevocation = (
  ik: KeyPair,
  dk: string,
  revokedAt: number,
  successor?: string
): Revocation => {
  const body: Omit<Revocation, 'sig'> = { v: 1, ik: keyId(ik.pk), dk, revoked_at: revokedAt }
  if (successor !== undefined) body.successor = successor
  return { ...body, sig: signTagged(ik.sk, TAG.revoke, body) }
}

export const verifyRevocation = (x: unknown, ik?: string): x is Revocation => {
  if (!isRecord(x) || !onlyKeys(x, ['v', 'ik', 'dk', 'revoked_at', 'sig'], ['successor']))
    return false
  const r = x as unknown as Revocation
  if (
    r.v !== 1 ||
    !isKeyId(r.ik) ||
    !isKeyId(r.dk) ||
    !isInt(r.revoked_at) ||
    (r.successor !== undefined && !isKeyId(r.successor)) ||
    (ik !== undefined && r.ik !== ik)
  )
    return false
  try {
    return verifyTagged(r.ik, TAG.revoke, revocationBody(r), r.sig)
  } catch {
    return false
  }
}

// The devices an identity may use now: certified and not revoked.
export const liveCerts = (certs: Cert[], revocations: Revocation[]) => {
  const revoked = new Set(revocations.map(r => r.dk))
  return certs.filter(c => !revoked.has(c.dk))
}

// ----- Profile -----

export interface Profile {
  v: 1
  ik: string
  name: string
  color?: string
  updated: number
  sig: string
}

const COLOR = /^#[0-9a-f]{6}$/

// Trimmed, NFC, without control characters, at most NAME_MAX characters.
export const cleanName = (raw: string) =>
  [
    ...nfc(raw)
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2066-\u2069]/g, '')
      .trim(),
  ]
    .slice(0, NAME_MAX)
    .join('')
    .trim()

const profileBody = ({ v, ik, name, color, updated }: Profile) =>
  color === undefined ? { v, ik, name, updated } : { v, ik, name, color, updated }

export const signProfile = (
  ik: KeyPair,
  name: string,
  updated: number,
  color?: string
): Profile => {
  const body: Omit<Profile, 'sig'> = { v: 1, ik: keyId(ik.pk), name: cleanName(name), updated }
  if (color !== undefined && COLOR.test(color)) body.color = color
  return { ...body, sig: signTagged(ik.sk, TAG.profile, body) }
}

export const verifyProfile = (x: unknown, ik?: string): x is Profile => {
  if (!isRecord(x) || !onlyKeys(x, ['v', 'ik', 'name', 'updated', 'sig'], ['color'])) return false
  const p = x as unknown as Profile
  if (
    p.v !== 1 ||
    !isKeyId(p.ik) ||
    typeof p.name !== 'string' ||
    p.name !== cleanName(p.name) ||
    !p.name ||
    !isInt(p.updated) ||
    (p.color !== undefined && (typeof p.color !== 'string' || !COLOR.test(p.color))) ||
    (ik !== undefined && p.ik !== ik)
  )
    return false
  try {
    return verifyTagged(p.ik, TAG.profile, profileBody(p), p.sig)
  } catch {
    return false
  }
}

// ----- Succession: an identity reset signed by the old and the new key -----

export interface Succession {
  v: 1
  old: string
  new: string
  at: number
  sig_old: string
  sig_new: string
}

const successionBody = (s: Succession) => ({ v: s.v, old: s.old, new: s.new, at: s.at })

export const signSuccession = (old: KeyPair, next: KeyPair, at: number): Succession => {
  const body = { v: 1 as const, old: keyId(old.pk), new: keyId(next.pk), at }
  return {
    ...body,
    sig_old: signTagged(old.sk, TAG.succession, body),
    sig_new: signTagged(next.sk, TAG.succession, body),
  }
}

export const verifySuccession = (x: unknown): x is Succession => {
  if (!isRecord(x) || !onlyKeys(x, ['v', 'old', 'new', 'at', 'sig_old', 'sig_new'])) return false
  const s = x as unknown as Succession
  if (s.v !== 1 || !isKeyId(s.old) || !isKeyId(s.new) || s.old === s.new || !isInt(s.at))
    return false
  const body = successionBody(s)
  try {
    return (
      verifyTagged(s.old, TAG.succession, body, s.sig_old) &&
      verifyTagged(s.new, TAG.succession, body, s.sig_new)
    )
  } catch {
    return false
  }
}

// ----- Account binding proof -----

// What POST /api/identity/p2p_binding wants signed by the identity key: the tag, the account
// (`user@host`), a zero byte and the time (unix seconds, decimal). The instance only vouches for
// a key that signed this, so nobody binds someone else's key to their account.
export const bindingMessage = (sub: string, ts: number) =>
  concat(utf8(TAG.bind), utf8(sub), utf8('\0'), utf8(String(ts)))

export const bindingProof = (ik: KeyPair, sub: string, ts: number) =>
  b64u(sign(ik.sk, bindingMessage(sub, ts)))

// ----- Fingerprint and peer ids -----

const hex = (b: Uint8Array) => [...b].map(x => x.toString(16).padStart(2, '0')).join('')

// The first 20 bytes of SHA-256(IK), as 10 groups of 4 hex digits.
export const fingerprint = (ik: string) => {
  const key = keyBytes(ik)
  if (!key) return ''
  return (hex(sha256(key).subarray(0, 20)).match(/.{4}/g) ?? []).join(' ')
}

const B32 = 'abcdefghijklmnopqrstuvwxyz234567'

export const base32 = (b: Uint8Array) => {
  let out = ''
  let bits = 0
  let acc = 0
  for (const byte of b) {
    acc = (acc << 8) | byte
    bits += 8
    while (bits >= 5) {
      out += B32[(acc >>> (bits - 5)) & 31]
      bits -= 5
    }
    acc &= (1 << bits) - 1
  }
  if (bits > 0) out += B32[(acc << (5 - bits)) & 31]
  return out
}

// The rendezvous id on the PeerServer. It reveals nothing about the identity, and only someone
// holding the device key can complete a handshake on it.
export const peerId = (dk: Uint8Array | string): string => {
  const key = typeof dk === 'string' ? keyBytes(dk) : dk
  if (!key) throw new Error('bad device key')
  return `rcp-${base32(sha256(concat(utf8(TAG.peer), key))).slice(0, 26)}`
}

export const SUFFIX_MAX = 3

// Squatting on an id only blocks it, so the owner retries with -1, -2, -3.
export const withSuffix = (id: string, n: number) => (n === 0 ? id : `${id}-${n}`)

export const peerIds = (dk: string) => {
  const base = peerId(dk)
  return Array.from({ length: SUFFIX_MAX + 1 }, (_, n) => withSuffix(base, n))
}

// The id without a retry suffix.
export const baseId = (id: string) => id.replace(/-[1-9]$/, '')

// The token that claims the peer id `id` of the device `dk` on a signaling server that asks for
// proof: the server's `challenge`, the device key, and its signature of both.
export const joinToken = (dk: KeyPair, id: string, challenge: string) =>
  `p1.${challenge}.${keyId(dk.pk)}.${b64u(sign(dk.sk, utf8(`${TAG.join}${id}\0${challenge}`)))}`
