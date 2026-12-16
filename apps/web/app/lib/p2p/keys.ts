import { signer } from '../crypto/sig'
import { SUITE } from '../crypto/suite'
import { b64u, jsonText, randomBytes } from './canonical'
import { answer, core } from './core_load'

// Identity key (IK): the long-term "who"; its id is the base64url public key (43 chars).
// Device key (DK): one per browser profile; it runs handshakes and signs events. The IK
// certifies each DK. Every signature covers a domain tag plus the canonical JSON of the record,
// so a signature made for one kind of record never verifies as another. The records, their
// checks and the ids are the P2P module's; making a key and signing bytes are the crypto
// module's, so hosted code that signs needs no P2P.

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

export const keyBytes = (id: unknown) =>
  typeof id === 'string' ? (core().keyBytes(id) ?? null) : null

export const isKeyId = (id: unknown): id is string => keyBytes(id) !== null

export const sign = (sk: Uint8Array, msg: Uint8Array): Uint8Array =>
  signedBy(sk, key => key.sign(msg).slice(1))

export const signTagged = (sk: Uint8Array, tag: string, body: unknown) =>
  core().signTagged(sk, tag, jsonText(body))

// The cofactored check: canonical encodings, no small-order key, s below the group order and
// [8](sB - R - kA) = 0. Every replica of a room gives one answer for an event under it.
export const verify = (pk: Uint8Array, msg: Uint8Array, sig: Uint8Array) =>
  core().verifyCofactored(pk, msg, sig)

const tagged =
  (check: (pk: string, tag: string, body: string, sig: string) => boolean) =>
  (pk: string, tag: string, body: unknown, sig: unknown) =>
    typeof pk === 'string' && check(pk, tag, jsonText(body), jsonText(sig))

export const verifyTagged = tagged((...a) => core().verifyTagged(...a))

// RFC 8032 as the instance checks it: canonical encodings, no small-order key or R, s below the
// group order, and sB = R + kA without the cofactor. Only for the records the instance also
// verifies (creation and chain records, bind2 proofs), so both give one answer; every other
// signature takes the cofactored check, so replicas of one server never disagree.
export const verifyTaggedStrict = tagged((...a) => core().verifyTaggedStrict(...a))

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

export const signCert = (ik: KeyPair, dk: Uint8Array, created: number, label: string): Cert =>
  answer(core().signCert(ik.sk, dk, created, label))

export const isCert = (x: unknown): x is Cert => {
  return core().isCert(jsonText(x))
}

export const verifyCert = (x: unknown, ik?: string): x is Cert => {
  return core().verifyCert(jsonText(x), ik)
}

// ----- Hybrid keys -----

// Every identity and device key also has a hybrid key (Ed25519 and ML-DSA-65): the hybrid key of
// the same seed, which holds the same Ed25519 key, so ids stay what they are. An identity's
// upgrade statement binds its hybrid key to its id; a hybrid device certificate, signed by the
// identity's hybrid key, binds a device's hybrid key to the device. A peer that has met the
// statement takes only hybrid proofs from that identity from then on.

export const UPGRADE_CONTEXT = 'rchat-p2p-upgrade1\0'

// The hybrid key of a seed, with its suite id.
export const hybridPublicOf = (sk: Uint8Array) => core().hybridPublicOf(sk)

// A hybrid signature with the key of seed `sk`, with its suite id.
export const hybridSign = (sk: Uint8Array, msg: Uint8Array) => core().hybridSign(sk, msg)

// The statement that moves identity `ik` to its hybrid key.
export const upgradeStatement = (ik: KeyPair) => core().upgradeStatement(ik.sk)

export interface Hcert {
  v: 1
  ik: string
  dk: string
  // The device's hybrid key, with its suite id.
  dkh: string
  sig: string
}

export const signHcert = (ik: KeyPair, dk: KeyPair): Hcert => answer(core().signHcert(ik.sk, dk.sk))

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
  const both = core().verifyHybrid(ik, dk, statement, jsonText(hcert))
  if (!both) return null
  const pinLen = new DataView(both.buffer, both.byteOffset, 4).getUint32(0, true)
  return { pin: both.slice(4, 4 + pinLen), dkh: both.slice(4 + pinLen) }
}

// A hybrid signature by a device's hybrid key.
export const verifyHybridSig = (dkh: Uint8Array, msg: Uint8Array, sig: Uint8Array) =>
  core().verifyHybridSig(dkh, msg, sig)

// One signature check, as a batch carries it to wherever it runs (verify_pool.ts): an Ed25519
// key, or a hybrid key with its suite id.
export interface SigJob {
  kind: 'ed25519' | 'h1'
  key: Uint8Array
  msg: Uint8Array
  sig: Uint8Array
}

export const runSigJob = (j: SigJob): boolean =>
  core().runSigJob(j.kind === 'h1', j.key, j.msg, j.sig)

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
export const pinDigest = (pin: Uint8Array) => core().pinDigest(pin)

// The digest of a hybrid key given as text (`pinDigest` of its bytes).
const keyDigests = new Map<string, string>()
export const keyDigest = (keyh: string) => {
  let d = keyDigests.get(keyh)
  if (d === undefined) {
    d = core().keyDigest(keyh)
    if (d === undefined) throw new Error('not base64url')
    if (keyDigests.size >= 256) keyDigests.clear()
    keyDigests.set(keyh, d)
  }
  return d
}

// The hybrid key of a seed as records carry it: base64url, with its suite id.
export const hybridText = (sk: Uint8Array) => b64u(hybridPublicOf(sk))

// `keyh` as the hybrid key of id `id`: a valid hybrid key that holds the Ed25519 key the id
// names. Null otherwise.
export const hybridKeyOf = (id: unknown, keyh: unknown): Uint8Array | null =>
  core().hybridKeyOf(jsonText(id), jsonText(keyh)) ?? null

export const isHybridOf = (id: unknown, keyh: unknown): keyh is string =>
  hybridKeyOf(id, keyh) !== null

// A hybrid signature in base64url, with its suite id and its suite's length.
export const isHybridSig = (x: unknown): x is string =>
  typeof x === 'string' && core().isHybridSig(jsonText(x))

export const hybridSignTagged = (sk: Uint8Array, tag: string, body: unknown) =>
  core().hybridSignTagged(sk, tag, jsonText(body))

// A hybrid signature by `keyh` (a key a record or chain carries) over a tag and a record body.
export const verifyHybridTagged = tagged((...a) => core().verifyHybridTagged(...a))

// ----- Device revocation -----

export interface Revocation {
  v: 1
  ik: string
  dk: string
  revoked_at: number
  successor?: string
  sig: string
}

export const signRevocation = (
  ik: KeyPair,
  dk: string,
  revokedAt: number,
  successor?: string
): Revocation => answer(core().signRevocation(ik.sk, dk, revokedAt, successor))

export const verifyRevocation = (x: unknown, ik?: string): x is Revocation => {
  return core().verifyRevocation(jsonText(x), ik)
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

// Trimmed, NFC, without control characters, at most NAME_MAX characters.
export const cleanName = (raw: string) => core().cleanName(raw)

export const signProfile = (ik: KeyPair, name: string, updated: number, color?: string): Profile =>
  answer(core().signProfile(ik.sk, name, updated, color))

export const verifyProfile = (x: unknown, ik?: string): x is Profile => {
  return core().verifyProfile(jsonText(x), ik)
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

export const signSuccession = (old: KeyPair, next: KeyPair, at: number): Succession =>
  answer(core().signSuccession(old.sk, next.sk, at))

export const verifySuccession = (x: unknown): x is Succession => {
  return core().verifySuccession(jsonText(x))
}

// ----- Account binding proof -----

// What POST /api/identity/p2p_binding wants signed by the identity key: the tag, the account
// (`user@host`), a zero byte and the time (unix seconds, decimal). The instance only vouches for
// a key that signed this, so nobody binds someone else's key to their account.
export const bindingMessage = (sub: string, ts: number) => core().bindingMessage(sub, ts)

export const bindingProof = (ik: KeyPair, sub: string, ts: number) =>
  core().bindingProof(ik.sk, sub, ts)

// ----- Fingerprint and peer ids -----

// The first 20 bytes of SHA-256(IK), as 10 groups of 4 hex digits.
export const fingerprint = (ik: string) => core().fingerprint(ik)

export const base32 = (b: Uint8Array) => core().base32(b)

// The rendezvous id on the PeerServer. It reveals nothing about the identity, and only someone
// holding the device key can complete a handshake on it.
export const peerId = (dk: Uint8Array | string): string => {
  const key = typeof dk === 'string' ? keyBytes(dk) : dk
  if (!key) throw new Error('bad device key')
  return core().peerId(key)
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
  core().joinToken(dk.sk, id, challenge)
