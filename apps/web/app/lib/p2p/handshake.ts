import { digest } from '../crypto/hash'
import { hkdf } from '../crypto/kdf'
import { decapsulate, encapsulate, ephemeral } from '../crypto/kem'
import type { Decapsulator } from '../crypto/load'
import { SUITE, isRefused, type HashName, type SuiteId } from '../crypto/suite'
import { isRecord } from '../bytes'
import {
  b64u,
  bytesOf,
  canonicalBytes,
  concat,
  fromB64u,
  parseCanonicalBytes,
  randomBytes,
  utf8,
} from './canonical'
import { gcmOpen, gcmSeal, HANDSHAKE_MAX, nonceOf } from './frames'
import {
  baseId,
  hybridSign,
  keyBytes,
  peerId,
  pinDigest,
  sign,
  verify,
  verifyCert,
  verifyHybrid,
  verifyHybridSig,
  type Cert,
  type Hcert,
  type KeyPair,
} from './keys'
import { NONCE_LEN } from './acl/rules'

// SIGMA-I over the PeerJS data channel. The signaling server relays the SDP and
// could sit in the middle of DTLS, so confidentiality never relies on DTLS: both sides prove
// possession of their device key over a transcript bound to both peer ids, and the initiator's
// identity travels encrypted, so an active prober learns nothing about who dialed.
//
//   I -> R  H1 {v, e: ek_i, n_i, purpose}
//   R -> I  H2 {e: c, n_r, box: AES-GCM(k_hs, 0, {certR, sigR})}, (c, ss) = Encaps(ek_i)
//           sigR = Ed25519(dk_r, auth || "R" || T1 || peerId_i || peerId_r)
//   I -> R  H3 {box: AES-GCM(k_hs, 1, {certI, sigI})}, sigI = Ed25519(dk_i, auth || "I" || T2)
//
//   T1 = H(H1 || c || n_r), T2 = H(T1 || H2), k_hs = HKDF-H(ss, T1, hs)
//   traffic keys = HKDF-H(ss, H(T2 || H3), tx) -> k_i2r || k_r2i
//
// Version 2 exchanges an X-Wing key and hashes with SHA-512, so traffic recorded today stays
// private against a quantum computer, and proves each side with hybrid keys: the box carries the
// identity's upgrade statement and hybrid device certificate (keys.ts), and sigR and sigI are
// signatures by the device's hybrid key. Version 1 is X25519 with SHA-256 (the ciphertext is the
// responder's ephemeral public key) and Ed25519 device signatures, for peers that speak no other.

export type Purpose = 'peer' | 'rekey'

export type Version = 1 | 2

export const VERSIONS: readonly Version[] = [1, 2]

interface Params {
  suite: SuiteId
  hash: HashName
  // The ephemeral key and the ciphertext, without their suite id.
  key: number
  ciphertext: number
  auth: string
  hs: string
  tx: string
  bulk: string
}

const PARAMS: Record<Version, Params> = {
  1: {
    suite: SUITE.c1,
    hash: 'sha256',
    key: 32,
    ciphertext: 32,
    auth: 'rchat-p2p-auth1\0',
    hs: 'rchat-p2p hs1',
    tx: 'rchat-p2p tx1',
    bulk: 'rchat-p2p bulk1',
  },
  2: {
    suite: SUITE.h1,
    hash: 'sha512',
    key: 1216,
    ciphertext: 1120,
    auth: 'rchat-p2p-auth2\0',
    hs: 'rchat-p2p hs2',
    tx: 'rchat-p2p tx2',
    bulk: 'rchat-p2p bulk2',
  },
}

const isVersion = (v: unknown): v is Version => v === 1 || v === 2

export interface Me {
  dk: KeyPair
  cert: Cert
  // The peer id we are registered under, suffix included.
  peer: string
  // Our identity's upgrade statement and our hybrid device certificate; null on a device without
  // the identity key, which runs only version 1.
  hybrid: { up: Uint8Array; hcert: Hcert } | null
}

export interface Remote {
  cert: Cert
  ik: string
  dk: string
  // Version 2: the digest of the identity's hybrid key its statement pins (keys.ts `pinDigest`).
  hk: string | null
}

export interface Keys {
  send: Uint8Array
  recv: Uint8Array
  bulkSend: Uint8Array
  bulkRecv: Uint8Array
}

export interface Established {
  remote: Remote
  keys: Keys
  version: Version
}

export class HandshakeError extends Error {}

const fail = (why: string): never => {
  throw new HandshakeError(why)
}

const enc = (s: string) => utf8(s)

const withSuite = (suite: SuiteId, raw: Uint8Array) => {
  const out = new Uint8Array(raw.length + 1)
  out[0] = suite
  out.set(raw, 1)
  return out
}

const parse = (bytes: Uint8Array, keys: string[]) => {
  if (bytes.length > HANDSHAKE_MAX) fail('handshake too large')
  let v: unknown
  try {
    v = parseCanonicalBytes(bytes)
  } catch {
    return fail('malformed handshake')
  }
  // Fields a newer version adds are left unread: the transcript already covers the raw bytes.
  if (!isRecord(v) || !keys.every(k => k in v)) fail('malformed handshake')
  return v as Record<string, unknown>
}

const hsKey = (p: Params, ss: Uint8Array, t1: Uint8Array) => hkdf(p.hash, ss, t1, enc(p.hs), 32)

const traffic = (
  p: Params,
  ss: Uint8Array,
  t2: Uint8Array,
  h3: Uint8Array,
  initiator: boolean
): Keys => {
  const salt = digest(p.hash, concat(t2, h3))
  const tx = hkdf(p.hash, ss, salt, enc(p.tx), 64)
  const bulk = hkdf(p.hash, ss, salt, enc(p.bulk), 64)
  const [i2r, r2i] = [tx.slice(0, 32), tx.slice(32)]
  const [bi2r, br2i] = [bulk.slice(0, 32), bulk.slice(32)]
  return initiator
    ? { send: i2r, recv: r2i, bulkSend: bi2r, bulkRecv: br2i }
    : { send: r2i, recv: i2r, bulkSend: br2i, bulkRecv: bi2r }
}

// Signs `msg` as this device under the version's keys.
const signAs = (version: Version, me: Me, msg: Uint8Array) =>
  version === 2 ? hybridSign(me.dk.sk, msg) : sign(me.dk.sk, msg)

const authBox = async (
  version: Version,
  key: Uint8Array,
  counter: number,
  me: Me,
  sig: Uint8Array
) => {
  const body =
    version === 2 && me.hybrid
      ? { cert: me.cert, up: b64u(me.hybrid.up), hcert: me.hybrid.hcert, sig: b64u(sig) }
      : { cert: me.cert, sig: b64u(sig) }
  return gcmSeal(key, nonceOf(counter), canonicalBytes(body))
}

interface Opened {
  cert: Cert
  hk: string | null
  // Whether the device signed `msg` under the version's keys.
  signed(msg: Uint8Array): boolean
}

const openAuth = async (
  version: Version,
  key: Uint8Array,
  counter: number,
  box: unknown
): Promise<Opened> => {
  let raw: Uint8Array
  try {
    raw = await gcmOpen(key, nonceOf(counter), b64Bytes(box))
  } catch {
    return fail('handshake did not decrypt')
  }
  const v = parse(raw, version === 2 ? ['cert', 'up', 'hcert', 'sig'] : ['cert', 'sig'])
  if (!verifyCert(v.cert)) return fail('bad certificate')
  const cert = v.cert
  const sig = b64Bytes(v.sig)
  if (version === 1) {
    if (sig.length !== 64) return fail('bad signature')
    const dk = keyBytes(cert.dk) as Uint8Array
    return { cert, hk: null, signed: msg => verify(dk, msg, sig) }
  }
  const proof = verifyHybrid(cert.ik, cert.dk, b64Bytes(v.up), v.hcert)
  if (!proof) return fail('bad hybrid proof')
  return {
    cert,
    hk: pinDigest(proof.pin),
    signed: msg => verifyHybridSig(proof.dkh, msg, sig),
  }
}

const b64Bytes = (x: unknown): Uint8Array => {
  if (typeof x !== 'string' || x.length > HANDSHAKE_MAX) return fail('malformed handshake')
  try {
    return fromB64u(x)
  } catch {
    return fail('malformed handshake')
  }
}

const wipe = (...bs: Uint8Array[]) => bs.forEach(b => b.fill(0))

export class Initiator {
  private p: Params
  private e: Decapsulator
  private n = randomBytes(NONCE_LEN)
  private h1Bytes: Uint8Array | null = null
  private done = false

  readonly version: Version

  constructor(
    private me: Me,
    // The peer id we dialed.
    private dialed: string,
    private purpose: Purpose = 'peer',
    // Version 2 needs our hybrid proof; without it the classical version runs.
    version: Version = 2
  ) {
    this.version = me.hybrid ? version : 1
    this.p = PARAMS[this.version]
    this.e = ephemeral(this.p.suite)
  }

  h1(): Uint8Array {
    this.h1Bytes = canonicalBytes({
      v: this.version,
      e: b64u(this.e.publicKey().subarray(1)),
      n: b64u(this.n),
      purpose: this.purpose,
    })
    return this.h1Bytes
  }

  async h2(bytes: Uint8Array): Promise<Established & { h3: Uint8Array }> {
    if (this.done || !this.h1Bytes) fail('unexpected H2')
    this.done = true
    const { p } = this
    try {
      const v = parse(bytes, ['e', 'n', 'box'])
      const c = bytesOf(v.e, p.ciphertext)
      const nr = bytesOf(v.n, NONCE_LEN)
      if (!c || !nr) return fail('malformed H2')
      const secret = decapsulate(this.e, withSuite(p.suite, c))
      if (isRefused(secret)) return fail('bad ephemeral key')
      const ss = secret
      const t1 = digest(p.hash, concat(this.h1Bytes as Uint8Array, c, nr))
      const k = hsKey(p, ss, t1)
      const { cert, hk, signed } = await openAuth(this.version, k, 0, v.box)
      const dk = keyBytes(cert.dk) as Uint8Array
      if (peerId(dk) !== baseId(this.dialed)) fail('wrong peer')
      if (!signed(concat(enc(`${p.auth}R`), t1, enc(this.me.peer), enc(this.dialed))))
        fail('bad responder signature')
      const t2 = digest(p.hash, concat(t1, bytes))
      const sigI = signAs(this.version, this.me, concat(enc(`${p.auth}I`), t2))
      const h3 = canonicalBytes({
        box: b64u(await authBox(this.version, k, 1, this.me, sigI)),
      })
      const keys = traffic(p, ss, t2, h3, true)
      wipe(ss, k)
      return { h3, remote: { cert, ik: cert.ik, dk: cert.dk, hk }, keys, version: this.version }
    } finally {
      this.e.free()
    }
  }
}

export class Responder {
  private n = randomBytes(NONCE_LEN)
  private state: {
    p: Params
    version: Version
    ss: Uint8Array
    t2: Uint8Array
    k: Uint8Array
  } | null = null
  private stage: 'h1' | 'h3' | 'done' = 'h1'

  constructor(
    private me: Me,
    // The peer id the connection came from.
    private from: string,
    private purpose: Purpose = 'peer',
    // The versions this side takes: both for a new session, the session's own for a rekey.
    private versions: readonly Version[] = VERSIONS
  ) {}

  async h1(bytes: Uint8Array): Promise<Uint8Array> {
    if (this.stage !== 'h1') fail('unexpected H1')
    this.stage = 'h3'
    const v = parse(bytes, ['v', 'e', 'n', 'purpose'])
    if (!isVersion(v.v) || !this.versions.includes(v.v)) return fail('unsupported version')
    if (v.v === 2 && !this.me.hybrid) return fail('unsupported version')
    const version = v.v
    const p = PARAMS[version]
    if (v.purpose !== this.purpose) fail('wrong purpose')
    const ei = bytesOf(v.e, p.key)
    if (!ei || !bytesOf(v.n, NONCE_LEN)) return fail('malformed H1')
    const sent = encapsulate(withSuite(p.suite, ei))
    if (isRefused(sent)) return fail('bad ephemeral key')
    const c = sent.ciphertext.subarray(1)
    const ss = sent.secret
    const t1 = digest(p.hash, concat(bytes, c, this.n))
    const k = hsKey(p, ss, t1)
    const sigR = signAs(
      version,
      this.me,
      concat(enc(`${p.auth}R`), t1, enc(this.from), enc(this.me.peer))
    )
    const h2 = canonicalBytes({
      e: b64u(c),
      n: b64u(this.n),
      box: b64u(await authBox(version, k, 0, this.me, sigR)),
    })
    this.state = { p, version, ss, k, t2: digest(p.hash, concat(t1, h2)) }
    return h2
  }

  async h3(bytes: Uint8Array): Promise<Established> {
    const st = this.state
    if (this.stage !== 'h3' || !st) return fail('unexpected H3')
    this.stage = 'done'
    this.state = null
    const v = parse(bytes, ['box'])
    const { cert, hk, signed } = await openAuth(st.version, st.k, 1, v.box)
    const dk = keyBytes(cert.dk) as Uint8Array
    if (peerId(dk) !== baseId(this.from)) fail('wrong peer')
    if (!signed(concat(enc(`${st.p.auth}I`), st.t2))) fail('bad initiator signature')
    const keys = traffic(st.p, st.ss, st.t2, bytes, false)
    wipe(st.ss, st.k)
    return { remote: { cert, ik: cert.ik, dk: cert.dk, hk }, keys, version: st.version }
  }
}
