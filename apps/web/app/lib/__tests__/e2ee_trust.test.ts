import { expect, test } from 'bun:test'
import { hybrid } from './fixtures/hybrid_keys'
import type { Directory } from '../api/gen'
import { b64u } from '../e2ee/bytes'
import { accountBytes, rotateBytes } from '../e2ee/certs'
import {
  ack,
  block,
  causeText,
  merge,
  observe,
  recentChange,
  seenOf,
  stateOf,
  trustBook,
  verify,
  CHANGE_MARK_MS,
  TRUST_RECORD,
  type TrustRecord,
} from '../e2ee/trust'

const seen = (aek: string, identity_seq: number, account_at = 0, approved_only = false) => ({
  aek,
  identity_seq,
  account_at,
  approved_only,
})

test('the first key seen is trusted on first use and unverified', () => {
  const { next, event } = observe('bob', undefined, seen('K1', 1), 10)
  expect(event).toBe('none')
  expect(next.first_aek).toBe('K1')
  expect(stateOf(next, 'K1')).toBe('unverified')
  expect(stateOf(undefined, 'K1')).toBe('unverified')
})

test('a record keeps account keys of the profile suite as it is stored and read back', () => {
  const aek = b64u(hybrid.getPublicKey(new Uint8Array(32).fill(7)))
  const r = verify(observe('bob', undefined, seen(aek, 1), 10).next, aek, 20)
  const parsed = TRUST_RECORD.parse(r)
  expect(parsed.ok && parsed.value).toEqual(r)
})

test('verified, then a new key makes it changed until verified again', () => {
  const r0 = observe('bob', undefined, seen('K1', 1), 10).next
  const r1 = verify(r0, 'K1', 20)
  expect(stateOf(r1, 'K1')).toBe('verified')
  const { next: r2, event } = observe('bob', r1, { ...seen('K2', 2), cause: 'new_key' }, 30)
  expect(event).toBe('key_changed')
  expect(r2.first_aek).toBe('K2')
  expect(r2.verified_aek).toBe('K1')
  expect(stateOf(r2, 'K2')).toBe('changed')
  expect(r2.changed_at).toBe(30)
  expect(causeText(r2.cause)).toBe('They made a new key')
  expect(stateOf(verify(r2, 'K2', 40), 'K2')).toBe('verified')
})

test("an unverified account's key change moves the first key and stays marked 30 days", () => {
  const r0 = observe('bob', undefined, seen('K1', 1), 0).next
  const { next, event } = observe('bob', r0, { ...seen('K2', 2), cause: 'replaced' }, 1000)
  expect(event).toBe('key_changed')
  expect(stateOf(next, 'K2')).toBe('unverified')
  expect(causeText(next.cause)).toBe('Their key was replaced')
  expect(recentChange(next, 1000 + CHANGE_MARK_MS - 1)).toBe(true)
  expect(recentChange(next, 1000 + CHANGE_MARK_MS)).toBe(false)
})

test('a lower identity sequence is refused and keeps the record', () => {
  const r0 = observe('bob', undefined, seen('K2', 2), 0).next
  const out = observe('bob', r0, seen('K1', 1), 5)
  expect(out.event).toBe('refused_lower')
  expect(out.next).toBe(r0)
})

test('an older account record keeps the newer one', () => {
  const r0 = observe('bob', undefined, seen('K1', 1, 50, true), 0).next
  const r1 = observe('bob', r0, seen('K1', 1, 40, false), 1).next
  expect(r1.approved_only).toBe(true)
  expect(r1.account_at).toBe(50)
  const r2 = observe('bob', r1, seen('K1', 1, 60, false), 2).next
  expect(r2.approved_only).toBe(false)
})

test('acknowledged and blocked devices', () => {
  const r0 = observe('bob', undefined, seen('K1', 1), 0).next
  const r1 = block(ack(ack(r0, 'd1'), 'd1'), 'd2', true)
  expect(r1.acked_devices).toEqual(['d1'])
  expect(r1.blocked_devices).toEqual(['d2'])
  expect(block(r1, 'd2', false).blocked_devices).toEqual([])
})

test('a restored record never wins over a newer local one', () => {
  const base: TrustRecord = observe('bob', undefined, seen('K2', 2, 10), 0).next
  const local = verify(ack(base, 'd1'), 'K2', 100)
  const older: TrustRecord = {
    ...observe('bob', undefined, seen('K1', 1, 5), 0).next,
    verified_aek: 'K1',
    verified_at: 50,
    blocked_devices: ['d9'],
  }
  const m = merge(local, older)
  expect(m.first_aek).toBe('K2')
  expect(m.verified_aek).toBe('K2')
  expect(m.account_at).toBe(10)
  expect(m.acked_devices).toEqual(['d1'])
  expect(m.blocked_devices).toEqual(['d9'])
  const newer: TrustRecord = { ...observe('bob', undefined, seen('K3', 3, 20), 0).next }
  const n = merge(local, newer)
  expect(n.first_aek).toBe('K3')
  expect(n.verified_aek).toBe('K2')
  expect(stateOf(n, 'K3')).toBe('changed')
})

const dirOf = (username: string, keys: Uint8Array[], approvedOnly?: boolean): Directory => {
  const pubs = keys.map(k => hybrid.getPublicKey(k))
  const seq = keys.length
  const at = 77
  return {
    identity_pub: b64u(pubs[seq - 1]),
    identity_seq: seq,
    devices: [],
    account:
      approvedOnly === undefined
        ? null
        : {
            approved_only: approvedOnly,
            at,
            sig: b64u(hybrid.sign(accountBytes(username, approvedOnly, at), keys[seq - 1])),
          },
    rotations:
      seq < 2
        ? []
        : [
            {
              seq,
              at: 5,
              device_id: null,
              old_pub: b64u(pubs[seq - 2]),
              new_pub: b64u(pubs[seq - 1]),
              sig: b64u(
                hybrid.sign(rotateBytes(username, pubs[seq - 2], pubs[seq - 1], seq), keys[seq - 2])
              ),
            },
          ],
  }
}

test('the directory gives the key, a signed account record and the cause of a change', () => {
  const k1 = new Uint8Array(32).fill(1)
  const k2 = new Uint8Array(32).fill(2)
  const first = seenOf('bob', dirOf('bob', [k1], true))
  expect(first?.approved_only).toBe(true)
  expect(first?.cause).toBeUndefined()
  expect(seenOf('bob', dirOf('bob', [k1, k2]))?.cause).toBe('new_key')
  const forged = dirOf('bob', [k1, k2])
  forged.rotations[0].sig = null
  expect(seenOf('bob', forged)?.cause).toBe('replaced')
  const unsigned = dirOf('bob', [k1], true)
  if (unsigned.account) unsigned.account.sig = b64u(new Uint8Array(64))
  expect(seenOf('bob', unsigned)?.approved_only).toBe(false)
  expect(seenOf('bob', { ...dirOf('bob', [k1]), identity_pub: null })).toBeNull()
})

test('the book writes through and serves the leaf policy', async () => {
  const stored: TrustRecord[] = []
  let shown: Record<string, TrustRecord> = {}
  const book = trustBook(
    {
      all: async () => stored,
      put: async r => void stored.push(r),
    },
    () => 1000,
    all => (shown = all)
  )
  await book.load()
  const k1 = new Uint8Array(32).fill(1)
  const k2 = new Uint8Array(32).fill(2)
  expect(await book.see('bob', dirOf('bob', [k1]))).toBe('none')
  const aek1 = b64u(hybrid.getPublicKey(k1))
  expect(book.view.aek('bob')).toBe(aek1)
  await book.verify('bob', aek1)
  await book.ack('bob', 'd1')
  expect(book.view.acked('d1')).toBe(true)
  expect(await book.see('bob', dirOf('bob', [k1, k2]))).toBe('key_changed')
  expect(stateOf(shown.bob, b64u(hybrid.getPublicKey(k2)))).toBe('changed')
  expect(await book.see('bob', dirOf('bob', [k1]))).toBe('refused_lower')
  expect(book.view.aek('bob')).toBe(b64u(hybrid.getPublicKey(k2)))
  expect(stored.length).toBeGreaterThan(2)
})
