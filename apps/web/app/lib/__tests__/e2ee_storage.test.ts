import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { hmac } from '@noble/hashes/hmac.js'
import { sha256 } from '@noble/hashes/sha2.js'
import { b64u, cat, lp } from '../e2ee/bytes'
import { engine, type EngineDeps } from '../e2ee/engine'
import {
  openStore,
  readDevice,
  readGroup,
  readTrust,
  sharedLocalKey,
  wipe,
  writeMerge,
  writeTrust,
  type E2eeDb,
  type EpochExport,
  type GroupRecord,
} from '../e2ee/storage'
import type { E2eeWasm } from '../e2ee/wasm'

let made = 0
const scope = () => `test_${(made += 1)}`

const aes = () =>
  crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt'])

const bytes = (n: number, fill: number) => new Uint8Array(n).fill(fill)

const exportOf = (epoch: number, end: number | null = null): EpochExport => ({
  epoch,
  content: bytes(32, epoch),
  ephemeral: bytes(32, epoch + 1),
  call: bytes(32, epoch + 2),
  start: epoch * 100,
  end,
})

const record = (epoch: number, exports: EpochExport[]): GroupRecord => ({
  gid: 'ab'.repeat(16),
  blob: bytes(64, epoch),
  epoch,
  after: epoch * 10,
  at: epoch * 100,
  ownAt: null,
  exports,
  leafMap: [{ leaf: 0, device: 'cd'.repeat(16), signaturePub: 'k', from: 0, to: null }],
  seen: [],
})

// The database, with the options of every transaction it opened.
const watched = (db: E2eeDb) => {
  const seen: unknown[] = []
  const proxy = new Proxy(db, {
    get(target, prop) {
      if (prop === 'transaction')
        return (stores: string[], mode: IDBTransactionMode, opts?: unknown) => {
          seen.push(opts)
          return target.transaction(stores, mode, opts as IDBTransactionOptions)
        }
      const v = Reflect.get(target, prop) as unknown
      return typeof v === 'function' ? (v as (...a: unknown[]) => unknown).bind(target) : v
    },
  })
  return { db: proxy, seen }
}

// An MLS device that keeps a counter as its KeyPackage store.
class FakeDevice {
  packages = new Uint8Array([0])
  constructor(
    readonly username: string,
    readonly id: string,
    readonly signer?: Uint8Array
  ) {}
  signerSecret = () => this.signer ?? bytes(32, 7)
  signaturePub = () => bytes(32, 8)
  sign = (m: Uint8Array) => cat(bytes(1, 9), m)
  keyPackage = () => {
    this.packages = new Uint8Array([this.packages[0] + 1])
    return bytes(4, this.packages[0])
  }
  exportPackages = () => this.packages
  importPackages = (b: Uint8Array) => void (this.packages = b.slice())
  free = () => {}
}

const deps = (): EngineDeps => ({
  wasm: async () => ({ MlsDevice: FakeDevice }) as unknown as E2eeWasm,
  open: openStore,
  wipe,
})

describe('encryption storage', () => {
  test('storage writes are strict', async () => {
    const s = scope()
    const { db, seen } = watched(await openStore(s))
    const key = await aes()
    await writeMerge(db, key, record(1, [exportOf(1)]))
    expect(await readGroup(db, key, 'ab'.repeat(16))).not.toBeNull()
    expect(seen.length).toBeGreaterThan(1)
    for (const opts of seen) expect(opts).toEqual({ durability: 'strict' })
    db.close()
    await wipe(s)
  })

  test('a merge write is atomic', async () => {
    const s = scope()
    const db = await openStore(s)
    const key = await aes()
    await writeMerge(db, key, record(1, [exportOf(1)]))
    const broken = record(2, [exportOf(1, 200), { ...exportOf(2), epoch: Number.NaN }])
    expect(
      await writeMerge(db, key, broken).then(
        () => 'written',
        () => 'refused'
      )
    ).toBe('refused')
    const kept = await readGroup(db, key, 'ab'.repeat(16))
    expect(kept?.epoch).toBe(1)
    expect(kept?.blob).toEqual(bytes(64, 1))
    expect(kept?.exports.map(e => [e.epoch, e.end])).toEqual([[1, null]])
    await writeMerge(db, key, record(2, [exportOf(1, 200), exportOf(2)]))
    const next = await readGroup(db, key, 'ab'.repeat(16))
    expect(next?.exports.map(e => [e.epoch, e.end])).toEqual([
      [1, 200],
      [2, null],
    ])
    expect(next?.exports[1].content).toEqual(bytes(32, 2))
    expect(await readGroup(db, await aes(), 'ab'.repeat(16))).toBeNull()
    db.close()
    await wipe(s)
  })

  test('shared local key matches the spec input', async () => {
    const raw = bytes(32, 3)
    const share = bytes(32, 4)
    const key = await crypto.subtle.importKey(
      'raw',
      raw,
      { name: 'HMAC', hash: 'SHA-256' },
      false,
      ['sign']
    )
    const made = await sharedLocalKey(key, share)
    expect(made.extractable).toBe(false)
    const expected = hmac(sha256, raw, cat(lp('rchat shared local v1'), share, new Uint8Array([1])))
    const plain = await crypto.subtle.importKey('raw', expected, { name: 'AES-GCM' }, false, [
      'encrypt',
    ])
    const iv = bytes(12, 1)
    const enc = async (k: CryptoKey) =>
      new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, k, bytes(5, 6)))
    expect(await enc(made)).toEqual(await enc(plain))
  })

  test('a shared device wipes without a session', async () => {
    const s = scope()
    const share = b64u(bytes(32, 5))
    const first = engine(deps())
    expect(await first.start(s, true)).toBeNull()
    const made = await first.newDevice('ann', true, share)
    expect(made.shared).toBe(true)
    expect((await first.keyPackages(2, false, 0, 56)).length).toBe(2)
    await first.close()
    const again = engine(deps())
    expect(await again.start(s, true)).toEqual(made)
    expect(await again.sign(bytes(2, 1)).catch((e: Error) => e.message)).toBe(
      'This shared device needs its session to open'
    )
    expect(await again.unlock(b64u(bytes(32, 6)))).toBe(false)
    expect(await again.unlock(share)).toBe(true)
    expect(await again.sign(bytes(2, 1))).toEqual(new Uint8Array([9, 1, 1]))
    await again.close()
    const signedOut = engine(deps())
    expect(await signedOut.start(s, false)).toBeNull()
    const db = await openStore(s)
    expect(await readDevice(db)).toBeNull()
    db.close()
    await signedOut.forget()
  })

  test('a device of its own survives a start without a session', async () => {
    const s = scope()
    const first = engine(deps())
    await first.start(s, true)
    const made = await first.newDevice('ann', false)
    await first.close()
    const later = engine(deps())
    expect(await later.start(s, false)).toEqual(made)
    expect(await later.keyPackages(1, true, 0, 56)).toEqual([b64u(bytes(4, 1))])
    await later.forget()
    const gone = engine(deps())
    expect(await gone.start(s, true)).toBeNull()
    await gone.forget()
  })
})

test('trust records keep across an upgrade from the first storage version', async () => {
  const { openDB } = await import('idb')
  const name = scope()
  const v1 = await openDB(`rchat_e2ee:${name}`, 1, {
    upgrade(db) {
      db.createObjectStore('meta')
      db.createObjectStore('groups', { keyPath: 'gid' })
      db.createObjectStore('exports', { keyPath: ['gid', 'epoch'] })
    },
  })
  await v1.put('meta', { v: 1, identitySeq: 3, accountAt: 0 }, 'marks')
  v1.close()
  const db = await openStore(name)
  expect(await db.get('meta', 'marks')).toEqual({ v: 1, identitySeq: 3, accountAt: 0 })
  const row = {
    username: 'bob',
    first_aek: 'k',
    identity_seq: 1,
    account_at: 0,
    approved_only: false,
    acked_devices: [],
    blocked_devices: ['d'],
  }
  await writeTrust(db, [row])
  expect(await readTrust(db)).toEqual([row])
  db.close()
  await wipe(name)
})
