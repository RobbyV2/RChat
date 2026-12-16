import { expect, test } from 'bun:test'
import { hybrid } from './fixtures/hybrid_keys'
import type { Directory } from '../api/gen'
import { b64u } from '../e2ee/bytes'
import {
  causeText,
  recentChange,
  stateOf,
  trustBook,
  CHANGE_MARK_MS,
  TRUST_RECORD,
  type TrustCalls,
  type TrustEdit,
  type TrustRecord,
} from '../e2ee/trust'

const record = (o: Partial<TrustRecord> = {}): TrustRecord => ({
  username: 'bob',
  first_aek: 'K1',
  identity_seq: 1,
  account_at: 0,
  approved_only: false,
  acked_devices: [],
  blocked_devices: [],
  ...o,
})

test('an account reads unverified, verified, or changed after its key moved', () => {
  expect(stateOf(undefined, 'K1')).toBe('unverified')
  expect(stateOf(record(), 'K1')).toBe('unverified')
  expect(stateOf(record({ verified_aek: 'K1' }), 'K1')).toBe('verified')
  expect(stateOf(record({ first_aek: 'K2', verified_aek: 'K1' }), 'K2')).toBe('changed')
  expect(causeText('new_key')).toBe('They made a new key')
  expect(causeText('replaced')).toBe('Their key was replaced')
  expect(causeText(undefined)).toBeNull()
  const moved = record({ changed_at: 1000 })
  expect(recentChange(moved, 1000 + CHANGE_MARK_MS - 1)).toBe(true)
  expect(recentChange(moved, 1000 + CHANGE_MARK_MS)).toBe(false)
})

test('a record keeps account keys of the profile suite as it is stored and read back', () => {
  const aek = b64u(hybrid.getPublicKey(new Uint8Array(32).fill(7)))
  const r = record({ first_aek: aek, verified_aek: aek, verified_at: 20, cause: 'new_key' })
  const parsed = TRUST_RECORD.parse(r)
  expect(parsed.ok && parsed.value).toEqual(r)
})

const DIR: Directory = {
  identity_pub: 'K1',
  identity_seq: 1,
  devices: [],
  account: null,
  rotations: [],
}

test("the page's book shows what the device keeps and changes", async () => {
  const edits: [string, TrustEdit][] = []
  const calls: TrustCalls = {
    trust: async () => [record({ username: 'carol' })],
    trustSee: async username => ({ event: 'key_changed', record: record({ username }) }),
    trustEdit: async (username, edit) => {
      edits.push([username, edit])
      return username === 'bob' ? record({ verified_aek: 'K1' }) : null
    },
  }
  let shown: Record<string, TrustRecord> = {}
  const book = trustBook(calls, all => (shown = all))
  await book.load()
  expect(Object.keys(shown)).toEqual(['carol'])
  expect(await book.see('bob', DIR)).toBe('key_changed')
  expect(book.get('bob')?.first_aek).toBe('K1')
  await book.verify('bob', 'K1')
  expect(shown.bob.verified_aek).toBe('K1')
  await book.ack('dave', 'd1')
  await book.block('bob', 'd2', true)
  expect(edits).toEqual([
    ['bob', { verify: { aek: 'K1' } }],
    ['dave', { ack: { device: 'd1' } }],
    ['bob', { block: { device: 'd2', on: true } }],
  ])
  expect(book.get('dave')).toBeUndefined()
  book.take(record({ username: 'erin', first_aek: 'K9' }))
  expect(shown.erin.first_aek).toBe('K9')
  expect(Object.keys(book.all()).sort()).toEqual(['bob', 'carol', 'erin'])
})
