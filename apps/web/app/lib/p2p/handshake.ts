import { b64u, fromB64u } from './canonical'
import { answer, core, type HsInitiator, type HsResponder } from './core_load'
import type { Cert, Hcert, KeyPair } from './keys'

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
//
// The P2P module runs both sides.

export type Purpose = 'peer' | 'rekey'

export type Version = 1 | 2

export const VERSIONS: readonly Version[] = [1, 2]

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

// A refusal of the module, as a handshake error.
const refused = <T>(run: () => T): T => {
  try {
    return run()
  } catch (e) {
    throw new HandshakeError(e instanceof Error ? e.message : String(e))
  }
}

// This device as the module takes it.
export const meText = (me: Me) =>
  JSON.stringify({
    dk: b64u(me.dk.sk),
    cert: me.cert,
    peer: me.peer,
    hybrid: me.hybrid ? { up: b64u(me.hybrid.up), hcert: me.hybrid.hcert } : null,
  })

interface Made {
  remote: Remote
  version: Version
  keys: { send: string; recv: string; bulkSend: string; bulkRecv: string }
}

const establishedOf = (m: Made): Established => ({
  remote: m.remote,
  version: m.version,
  keys: {
    send: fromB64u(m.keys.send),
    recv: fromB64u(m.keys.recv),
    bulkSend: fromB64u(m.keys.bulkSend),
    bulkRecv: fromB64u(m.keys.bulkRecv),
  },
})

export class Initiator {
  private i: HsInitiator
  readonly version: Version

  constructor(
    me: Me,
    // The peer id we dialed.
    dialed: string,
    purpose: Purpose = 'peer',
    // Version 2 needs our hybrid proof; without it the classical version runs.
    version: Version = 2
  ) {
    this.i = new (core().HsInitiator)(meText(me), dialed, purpose, version)
    this.version = this.i.version() as Version
  }

  h1(): Uint8Array {
    return this.i.h1()
  }

  // The first message as both sides hold it, when a field was added on its way.
  set h1Bytes(bytes: Uint8Array) {
    this.i.agreeH1(bytes)
  }

  async h2(bytes: Uint8Array): Promise<Established & { h3: Uint8Array }> {
    const made = answer<Made & { h3: string }>(refused(() => this.i.h2(bytes)))
    return { ...establishedOf(made), h3: fromB64u(made.h3) }
  }
}

export class Responder {
  private r: HsResponder

  constructor(
    me: Me,
    // The peer id the connection came from.
    from: string,
    purpose: Purpose = 'peer',
    // The versions this side takes: both for a new session, the session's own for a rekey.
    versions: readonly Version[] = VERSIONS
  ) {
    this.r = new (core().HsResponder)(meText(me), from, purpose, Uint8Array.from(versions))
  }

  async h1(bytes: Uint8Array): Promise<Uint8Array> {
    return refused(() => this.r.h1(bytes))
  }

  async h3(bytes: Uint8Array): Promise<Established> {
    return establishedOf(answer<Made>(refused(() => this.r.h3(bytes))))
  }
}
