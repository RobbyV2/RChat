// Verifying another account by comparing seven emoji, over relay frames that carry only public
// values. The side that starts commits to its ephemeral key before it sees the other's, so
// neither side can steer the emoji. Once both people confirm the match, each side MACs its
// account key and device key under the shared secret, and checks the other's.
import { x25519 } from '@noble/curves/ed25519.js'
import { hkdf } from '@noble/hashes/hkdf.js'
import { hmac } from '@noble/hashes/hmac.js'
import { sha256 } from '@noble/hashes/sha2.js'
import type { Cancel, Scheduler } from '../clock'
import { b64u, cat, hex, lp, unb64u, unhex } from './bytes'

export type SasFrame =
  | { kind: 'start'; txn: string; from_device: string; commit: string }
  | { kind: 'accept'; B_eph_pub: string }
  | { kind: 'key'; A_eph_pub: string }
  | { kind: 'mac'; aek: string; device: string }
  | { kind: 'done' }
  | { kind: 'cancel'; reason: string }

export interface SasSide {
  username: string
  device: string
  ephPub: Uint8Array
}

export const startBytes = (txn: Uint8Array, username: string, device: string) =>
  cat(lp('rchat sas start v1'), txn, lp(username.toLowerCase()), lp(device))

export const commitOf = (ephPub: Uint8Array, start: Uint8Array) => sha256(cat(ephPub, start))

export const transcript = (txn: Uint8Array, a: SasSide, b: SasSide) =>
  cat(
    lp('rchat sas v1'),
    txn,
    ...[a, b].flatMap(s => [lp(s.username.toLowerCase()), lp(s.device), s.ephPub])
  )

export const sasBytes = (shared: Uint8Array, txn: Uint8Array, t: Uint8Array) =>
  hkdf(sha256, shared, txn, t, 6)

// Seven 6-bit indices from the first 42 bits.
export const emojiOf = (sas: Uint8Array) => {
  let n = 0n
  for (const b of sas) n = (n << 8n) | BigInt(b)
  return Array.from({ length: 7 }, (_, i) => Number((n >> BigInt(42 - 6 * i)) & 0x3fn))
}

export const macKey = (shared: Uint8Array, txn: Uint8Array, t: Uint8Array) =>
  hkdf(sha256, shared, txn, cat(lp('rchat sas mac v1'), t), 32)

export const macOf = (key: Uint8Array, label: 'aek' | 'device', value: Uint8Array) =>
  hmac(sha256, key, cat(lp(label), value))

export const SAS_TIMEOUT_MS = 10 * 60_000

const TXN = /^[0-9a-f]{32}$/
// An account's device id, or a P2P device key.
const DEVICE = /^(?:[0-9a-f]{32}|[A-Za-z0-9_-]{43})$/
const KEY = /^[A-Za-z0-9_-]{43}$/
const MAC = KEY
const REASON_MAX = 64

// A relayed payload as a known frame; anything else reads as null and is ignored.
export const parseSasFrame = (p: unknown): SasFrame | null => {
  if (typeof p !== 'object' || p === null) return null
  const f = p as Record<string, unknown>
  const s = (k: string, re: RegExp) => (typeof f[k] === 'string' && re.test(f[k]) ? f[k] : null)
  switch (f.kind) {
    case 'start': {
      const txn = s('txn', TXN)
      const from = s('from_device', DEVICE)
      const commit = s('commit', KEY)
      return txn && from && commit ? { kind: 'start', txn, from_device: from, commit } : null
    }
    case 'accept': {
      const k = s('B_eph_pub', KEY)
      return k ? { kind: 'accept', B_eph_pub: k } : null
    }
    case 'key': {
      const k = s('A_eph_pub', KEY)
      return k ? { kind: 'key', A_eph_pub: k } : null
    }
    case 'mac': {
      const aek = s('aek', MAC)
      const device = s('device', MAC)
      return aek && device ? { kind: 'mac', aek, device } : null
    }
    case 'done':
      return { kind: 'done' }
    case 'cancel':
      return {
        kind: 'cancel',
        reason: typeof f.reason === 'string' ? f.reason.slice(0, REASON_MAX) : '',
      }
    default:
      return null
  }
}

export type SasState = 'incoming' | 'waiting' | 'compare' | 'confirmed' | 'verified' | 'failed'

export interface SasMe {
  username: string
  device: string
  aek: Uint8Array
  signaturePub: Uint8Array
}

// The peer's account key as this side sees it, and the signature key of its device `device`
// when that device is certified under it; null when it isn't.
export type PeerKeys = (
  device: string
) => Promise<{ aek: Uint8Array; signaturePub: Uint8Array } | null>

export interface SasDeps {
  me: SasMe
  peer: string
  // Sends a frame to the peer, to its device once known.
  send: (f: SasFrame, toDevice: string | null, txn: string) => void
  keys: PeerKeys
  time: Pick<Scheduler, 'after'>
  random?: (n: number) => Uint8Array
  // Runs once the peer's MACs check out, with the account key that was verified.
  verified: (aek: Uint8Array) => void
  changed: () => void
}

export interface Sas {
  txn: string
  peer: string
  // The peer's device, once known.
  peerDevice(): string | null
  state(): SasState
  // Why it failed, when it did.
  reason(): string | null
  emoji(): number[] | null
  accept(): void
  confirm(): void
  cancel(reason?: string): void
  // A frame relayed from the peer's device `from`.
  onFrame(f: SasFrame, from: string): void
}

const randomBytes = (n: number) => crypto.getRandomValues(new Uint8Array(n))

function machine(
  d: SasDeps,
  role: 'a' | 'b',
  txnBytes: Uint8Array,
  start: { commit: Uint8Array; peerDevice: string | null }
): Sas {
  const random = d.random ?? randomBytes
  const txn = hex(txnBytes)
  const secret = random(32)
  const ephPub = x25519.getPublicKey(secret)
  let state: SasState = role === 'a' ? 'waiting' : 'incoming'
  let why: string | null = null
  let peerDevice = start.peerDevice
  let peerEph: Uint8Array | null = null
  let shared: Uint8Array | null = null
  let t: Uint8Array | null = null
  let emoji: number[] | null = null
  let peerMac: { aek: string; device: string } | null = null
  let timer: Cancel | null = null

  const arm = () => {
    timer?.()
    timer = d.time.after(SAS_TIMEOUT_MS, () => cancel('timeout'))
  }
  const end = (next: 'verified' | 'failed', reason: string | null) => {
    timer?.()
    timer = null
    secret.fill(0)
    shared?.fill(0)
    state = next
    why = reason
    d.changed()
  }
  const send = (f: SasFrame) => d.send(f, peerDevice, txn)
  const cancel = (reason = 'cancelled') => {
    if (state === 'verified' || state === 'failed') return
    send({ kind: 'cancel', reason })
    end('failed', reason)
  }
  const derive = () => {
    if (!peerEph || !peerDevice) return
    const me = { username: d.me.username, device: d.me.device, ephPub }
    const them = { username: d.peer, device: peerDevice, ephPub: peerEph }
    const [a, b] = role === 'a' ? [me, them] : [them, me]
    shared = x25519.getSharedSecret(secret, peerEph)
    t = transcript(txnBytes, a, b)
    emoji = emojiOf(sasBytes(shared, txnBytes, t))
    state = 'compare'
    arm()
    d.changed()
  }
  const check = async () => {
    if (state !== 'confirmed' || !peerMac || !shared || !t || !peerDevice) return
    const mac = peerMac
    const k = macKey(shared, txnBytes, t)
    const keys = await d.keys(peerDevice)
    if (state !== 'confirmed') return
    const same = (a: Uint8Array, b: string) => b64u(a) === b
    if (
      !keys ||
      !same(macOf(k, 'aek', keys.aek), mac.aek) ||
      !same(macOf(k, 'device', keys.signaturePub), mac.device)
    )
      return cancel('mismatch')
    send({ kind: 'done' })
    end('verified', null)
    d.verified(keys.aek)
  }

  arm()
  if (role === 'a')
    send({
      kind: 'start',
      txn,
      from_device: d.me.device,
      commit: b64u(commitOf(ephPub, startBytes(txnBytes, d.me.username, d.me.device))),
    })
  return {
    txn,
    peer: d.peer,
    peerDevice: () => peerDevice,
    state: () => state,
    reason: () => why,
    emoji: () => emoji,
    accept() {
      if (state !== 'incoming') return
      state = 'waiting'
      send({ kind: 'accept', B_eph_pub: b64u(ephPub) })
      arm()
      d.changed()
    },
    confirm() {
      if (state !== 'compare' || !shared || !t) return
      const k = macKey(shared, txnBytes, t)
      send({
        kind: 'mac',
        aek: b64u(macOf(k, 'aek', d.me.aek)),
        device: b64u(macOf(k, 'device', d.me.signaturePub)),
      })
      state = 'confirmed'
      d.changed()
      void check()
    },
    cancel,
    onFrame(f, from) {
      if (state === 'verified' || state === 'failed') return
      if (peerDevice && from !== peerDevice) return
      switch (f.kind) {
        case 'cancel':
          return end('failed', f.reason || 'cancelled')
        case 'accept': {
          if (role !== 'a' || state !== 'waiting' || peerEph) return
          const k = unb64u(f.B_eph_pub)
          if (!k) return cancel('malformed')
          peerDevice = from
          peerEph = k
          send({ kind: 'key', A_eph_pub: b64u(ephPub) })
          return derive()
        }
        case 'key': {
          if (role !== 'b' || state !== 'waiting' || peerEph || !peerDevice) return
          const k = unb64u(f.A_eph_pub)
          if (!k) return cancel('malformed')
          const committed = commitOf(k, startBytes(txnBytes, d.peer, peerDevice))
          if (b64u(committed) !== b64u(start.commit)) return cancel('mismatch')
          peerEph = k
          return derive()
        }
        case 'mac':
          if (state !== 'compare' && state !== 'confirmed') return
          peerMac = { aek: f.aek, device: f.device }
          arm()
          return void check()
        case 'done':
        case 'start':
          return
      }
    },
  }
}

// Starts a check with `peer`'s devices; the first device to accept continues it.
export function startSas(d: SasDeps): Sas {
  const random = d.random ?? randomBytes
  return machine(d, 'a', random(16), { commit: new Uint8Array(), peerDevice: null })
}

// A check `peer`'s device `from` started; it waits for this side to accept.
export function incomingSas(
  d: SasDeps,
  f: Extract<SasFrame, { kind: 'start' }>,
  from: string
): Sas | null {
  const txn = unhex(f.txn)
  const commit = unb64u(f.commit)
  if (!txn || txn.length !== 16 || !commit || commit.length !== 32 || f.from_device !== from)
    return null
  return machine(d, 'b', txn, { commit, peerDevice: from })
}
