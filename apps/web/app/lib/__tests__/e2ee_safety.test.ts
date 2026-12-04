import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { x25519 } from '@noble/curves/ed25519.js'
import { hybrid } from './fixtures/hybrid_keys'
import { ManualTime } from '../clock'
import { b64u, hex, unhex } from '../e2ee/bytes'
import { checkVerifyQr, fingerprint, safetyNumber, verifyQr } from '../e2ee/safety'
import {
  SAS_TIMEOUT_MS,
  commitOf,
  emojiOf,
  incomingSas,
  macKey,
  macOf,
  parseSasFrame,
  sasBytes,
  startBytes,
  startSas,
  transcript,
  type Sas,
  type SasFrame,
} from '../e2ee/sas'
import { SAS_EMOJI } from '../e2ee/sas_emoji'
import { safetyDigits } from '../p2p/safety'

const HERE = fileURLToPath(new URL('.', import.meta.url))
const vector = <I, O>(id: string) =>
  JSON.parse(
    readFileSync(join(HERE, `../../../../../crates/e2ee/tests/vectors/${id}.json`), 'utf8')
  ) as { in: I; out: O }

const bytes = (s: string) => {
  const b = unhex(s)
  if (!b) throw new Error('not hex')
  return b
}

test('V4: fingerprints and the safety number', () => {
  const v = vector<
    { cases: { a: string; a_seed: string; b: string; b_seed: string }[] },
    {
      cases: {
        a_aek: string
        b_aek: string
        a_fingerprint: string
        b_fingerprint: string
        safety_number: string[]
      }[]
    }
  >('v4')
  v.in.cases.forEach((c, i) => {
    const out = v.out.cases[i]
    const a = { username: c.a, aek: hybrid.getPublicKey(bytes(c.a_seed)) }
    const b = { username: c.b, aek: hybrid.getPublicKey(bytes(c.b_seed)) }
    expect([hex(a.aek), hex(b.aek)]).toEqual([out.a_aek, out.b_aek])
    expect(fingerprint(a.aek, a.username)).toBe(out.a_fingerprint)
    expect(fingerprint(b.aek, b.username)).toBe(out.b_fingerprint)
    expect(safetyNumber(a, b)).toEqual(out.safety_number)
    expect(safetyNumber(b, a)).toEqual(out.safety_number)
  })
})

test('P2P safety numbers stay what they were', () => {
  const recorded = JSON.parse(
    readFileSync(join(HERE, '../../../../../assets/safety_vectors.json'), 'utf8')
  ) as { p2p: { a: string; b: string; digits: string }[] }
  for (const c of recorded.p2p) {
    expect(safetyDigits(c.a, c.b)).toBe(c.digits)
    expect(safetyDigits(c.b, c.a)).toBe(c.digits)
  }
})

test('V5: the emoji check derivations', () => {
  const v = vector<Record<string, string>, Record<string, string | number[]>>('v5')
  const i = v.in
  const o = v.out
  const aPub = x25519.getPublicKey(bytes(i.a_secret))
  const bPub = x25519.getPublicKey(bytes(i.b_secret))
  expect(hex(aPub)).toBe(o.a_eph_pub as string)
  expect(hex(bPub)).toBe(o.b_eph_pub as string)
  const txn = bytes(i.txn)
  const start = startBytes(txn, i.a_user, i.a_device)
  expect(hex(start)).toBe(o.start_bytes as string)
  expect(hex(commitOf(aPub, start))).toBe(o.commit as string)
  const t = transcript(
    txn,
    { username: i.a_user, device: i.a_device, ephPub: aPub },
    { username: i.b_user, device: i.b_device, ephPub: bPub }
  )
  expect(hex(t)).toBe(o.transcript as string)
  const shared = x25519.getSharedSecret(bytes(i.a_secret), bPub)
  expect(hex(x25519.getSharedSecret(bytes(i.b_secret), aPub))).toBe(hex(shared))
  const sas = sasBytes(shared, txn, t)
  expect(hex(sas)).toBe(o.sas as string)
  expect(emojiOf(sas)).toEqual(o.emoji as number[])
  const k = macKey(shared, txn, t)
  expect(hex(k)).toBe(o.mac_key as string)
  expect(hex(macOf(k, 'aek', bytes(i.a_aek)))).toBe(o.a_mac_aek as string)
  expect(hex(macOf(k, 'device', bytes(i.a_signature_pub)))).toBe(o.a_mac_device as string)
  expect(hex(macOf(k, 'aek', bytes(i.b_aek)))).toBe(o.b_mac_aek as string)
  expect(hex(macOf(k, 'device', bytes(i.b_signature_pub)))).toBe(o.b_mac_device as string)
  expect(SAS_EMOJI).toHaveLength(64)
  expect(new Set(SAS_EMOJI.map(e => e.name)).size).toBe(64)
})

const party = (n: number) => ({
  username: '',
  aek: hybrid.getPublicKey(new Uint8Array(32).fill(n)),
})

test('verification codes match only when both pairs match', () => {
  const alice = { ...party(1), username: 'Alice' }
  const bob = { ...party(2), username: 'bob' }
  const shown = verifyQr(bob, alice)
  expect(checkVerifyQr(shown, alice, bob)).toBe('match')
  expect(checkVerifyQr(shown, alice, { ...bob, aek: party(3).aek })).toBe('mismatch')
  expect(checkVerifyQr(verifyQr(bob, { ...alice, aek: party(4).aek }), alice, bob)).toBe('mismatch')
  expect(checkVerifyQr(verifyQr(alice, bob), alice, bob)).toBe('mismatch')
  expect(shown.length).toBeLessThan(200)
  expect(checkVerifyQr('rchat-verify:2:bob', alice, bob)).toBeNull()
  expect(checkVerifyQr('hello', alice, bob)).toBeNull()
})

interface Side {
  sas: Sas | null
  verified: string[]
  device: string
}

// Two people's devices with a relay between them; `tamper` may change frames on the way.
const rig = (tamper: (f: SasFrame) => SasFrame = f => f) => {
  const time = new ManualTime()
  const keys = {
    alice: { aek: new Uint8Array(32).fill(1), signaturePub: new Uint8Array(32).fill(2) },
    bob: { aek: new Uint8Array(32).fill(3), signaturePub: new Uint8Array(32).fill(4) },
  }
  const a: Side = { sas: null, verified: [], device: 'a'.repeat(32) }
  const b: Side = { sas: null, verified: [], device: 'b'.repeat(32) }
  const deps = (me: 'alice' | 'bob', side: Side, other: Side, peer: 'alice' | 'bob') => ({
    me: { username: me, device: side.device, ...keys[me] },
    peer,
    keys: async (device: string) => (device === other.device ? keys[peer] : null),
    time,
    changed: () => {},
    verified: (aek: Uint8Array) => side.verified.push(b64u(aek)),
    send: (f: SasFrame) => {
      const g = parseSasFrame(JSON.parse(JSON.stringify(tamper(f))))
      if (!g) return
      if (g.kind === 'start' && other === b) {
        b.sas = incomingSas(deps('bob', b, a, 'alice'), g, a.device)
        return
      }
      queueMicrotask(() => other.sas?.onFrame(g, side.device))
    },
  })
  a.sas = startSas(deps('alice', a, b, 'bob'))
  return { a, b, time, keys }
}

const settle = () => new Promise(r => setTimeout(r, 0))

test('an emoji check verifies both sides when both confirm', async () => {
  const { a, b, keys } = rig()
  expect(b.sas?.state()).toBe('incoming')
  b.sas?.accept()
  await settle()
  await settle()
  expect(a.sas?.state()).toBe('compare')
  expect(b.sas?.state()).toBe('compare')
  expect(a.sas?.emoji()).toEqual(b.sas?.emoji() ?? [])
  a.sas?.confirm()
  await settle()
  expect(a.verified).toEqual([])
  b.sas?.confirm()
  for (let i = 0; i < 4; i++) await settle()
  expect(a.sas?.state()).toBe('verified')
  expect(b.sas?.state()).toBe('verified')
  expect(a.verified).toEqual([b64u(keys.bob.aek)])
  expect(b.verified).toEqual([b64u(keys.alice.aek)])
})

test("a key that doesn't match the commitment fails and marks nothing", async () => {
  const other = b64u(x25519.getPublicKey(new Uint8Array(32).fill(9)))
  const { a, b } = rig(f => (f.kind === 'key' ? { ...f, A_eph_pub: other } : f))
  b.sas?.accept()
  for (let i = 0; i < 4; i++) await settle()
  expect(b.sas?.state()).toBe('failed')
  expect(b.sas?.reason()).toBe('mismatch')
  expect(a.sas?.state()).toBe('failed')
  expect(a.verified).toEqual([])
  expect(b.verified).toEqual([])
})

test('a wrong MAC fails the check', async () => {
  const { a, b } = rig(f => (f.kind === 'mac' ? { ...f, aek: b64u(new Uint8Array(32)) } : f))
  b.sas?.accept()
  await settle()
  await settle()
  a.sas?.confirm()
  b.sas?.confirm()
  for (let i = 0; i < 4; i++) await settle()
  expect(a.verified).toEqual([])
  expect(b.verified).toEqual([])
  expect([a.sas?.state(), b.sas?.state()]).toEqual(['failed', 'failed'])
})

test('a cancel ends both sides and marks nothing', async () => {
  const { a, b } = rig()
  b.sas?.accept()
  await settle()
  await settle()
  b.sas?.cancel()
  await settle()
  expect(a.sas?.state()).toBe('failed')
  expect(b.sas?.state()).toBe('failed')
  a.sas?.confirm()
  expect(a.verified).toEqual([])
})

test('ten minutes without progress ends the check', async () => {
  const { a, b, time } = rig()
  b.sas?.accept()
  await settle()
  await settle()
  time.advance(SAS_TIMEOUT_MS - 1)
  expect(a.sas?.state()).toBe('compare')
  time.advance(1)
  await settle()
  expect(a.sas?.state()).toBe('failed')
  expect(a.sas?.reason()).toBe('timeout')
  expect(b.sas?.state()).toBe('failed')
  expect(a.verified).toEqual([])
})

test('frames from another device and unknown frames are ignored', async () => {
  const { a, b } = rig()
  expect(parseSasFrame({ kind: 'later', x: 1 })).toBeNull()
  expect(parseSasFrame({ kind: 'accept', B_eph_pub: 'short' })).toBeNull()
  b.sas?.accept()
  await settle()
  await settle()
  a.sas?.onFrame({ kind: 'cancel', reason: 'x' }, 'c'.repeat(32))
  expect(a.sas?.state()).toBe('compare')
  expect(b.sas?.peerDevice()).toBe(a.device)
})
