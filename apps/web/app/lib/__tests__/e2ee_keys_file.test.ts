import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { hex } from '../e2ee/bytes'
import { engine, type EngineDeps } from '../e2ee/engine'
import {
  DAMAGED_KEYS,
  NOT_KEYS,
  OTHER_ACCOUNT,
  exportKeys,
  importKeys,
  keysAad,
  readKeysFile,
  type KeysDeps,
} from '../e2ee/keys_file'
import { openBox, sealBox } from '../e2ee/keys_payload'
import type { Mls } from '../e2ee/mls_client'
import { localKeys, openStore, wipe } from '../e2ee/storage'
import { addExports, readExports, readMarks } from './helpers/e2ee_layout'
import { E2EE_MODULE, type E2eeWasm } from '../e2ee/wasm'
import { fromB64u, utf8 } from '../p2p/canonical'
import type { Kdf } from '../p2p/section'
import { passKey, passwordKey, TransferError, WRONG_PASS } from '../p2p/transfer'
import { built } from './helpers/perms'

const DIR = join(
  fileURLToPath(new URL('.', import.meta.url)),
  '../../../../../crates/e2ee/tests/vectors'
)

interface V15 {
  in: {
    passphrase: string
    tag: string
    kdf: Kdf
    salt: string
    iv: string
    plain: string
  }
  out: { key: string; aad: string; ct: string }
}
const v15 = JSON.parse(readFileSync(join(DIR, 'v15.json'), 'utf8')) as V15

const realWasm = async () => {
  const module = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  module.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
  return module
}

const SMALL: Kdf = { alg: 'argon2id', m: 64, t: 1, p: 1 }
const LOOSE = { min: { m: 8, t: 1, p: 1 }, max: { m: 256 * 1024, t: 10, p: 4 } }
const PASS = 'a long passphrase'
const GID = 'cd'.repeat(16)
const NOW = 1_800_000_000

const refusal = async (p: Promise<unknown>) => {
  try {
    await p
  } catch (e) {
    return e
  }
  throw new Error('expected a refusal')
}

let scopes = 0
const device = async (username = 'alice') => {
  const scope = `keys_${(scopes += 1)}`
  const deps: EngineDeps = { wasm: realWasm, open: openStore, wipe }
  const e = engine(deps)
  await e.start(scope, true)
  await e.newDevice(username, false)
  return { e, mls: e as unknown as Mls, scope }
}

// Epochs 0 to 3 of a group: 0 to 2 ended at 100, 200 and 300 past `NOW - 1000`, 3 is current.
const keep = async (scope: string, epochs = [0, 1, 2, 3]) => {
  const db = await openStore(scope)
  const keys = await localKeys(db)
  await addExports(
    db,
    keys.wrap,
    GID,
    epochs.map(epoch => ({
      epoch,
      content: new Uint8Array(32).fill(epoch + 1),
      ephemeral: new Uint8Array(),
      call: new Uint8Array(),
      start: NOW - 1000 + epoch * 100,
      end: epoch < 3 ? NOW - 1000 + epoch * 100 + 100 : null,
    }))
  )
  db.close()
}

const kept = async (scope: string) => {
  const db = await openStore(scope)
  const keys = await localKeys(db)
  const out = (await readExports(db, keys.wrap, GID)).map(e => [e.epoch, e.content[0]])
  db.close()
  return out
}

const marksOf = async (scope: string) => {
  const db = await openStore(scope)
  const m = await readMarks(db)
  db.close()
  return m
}

const withKey = async (d: Awaited<ReturnType<typeof device>>, seq = 1) => {
  const made = await d.e.newIdentity('alice', NOW)
  await d.e.certifySelf(NOW, seq)
  await d.e.keepIdentity(seq)
  return made.identity_pub
}

const depsOf = (mls: Mls): KeysDeps => ({ mls, kdf: SMALL, bounds: LOOSE })

const textOf = (b: Blob) => b.text()

describe('V15', () => {
  test('the passphrase key, on the page and in a worker', async () => {
    const salt = fromB64u(v15.in.salt)
    expect(hex(await passwordKey(utf8(v15.in.passphrase), salt, v15.in.kdf, {}, null))).toBe(
      v15.out.key
    )
    const spawn = () =>
      new Worker(new URL('../p2p/p2p.worker.ts', import.meta.url), { type: 'module' })
    expect(hex(await passwordKey(utf8(v15.in.passphrase), salt, v15.in.kdf, {}, spawn))).toBe(
      v15.out.key
    )
  }, 60_000)

  test('what the file binds, and its sealed text', async () => {
    expect(v15.in.tag).toBe('rchat-e2ee-keys1\0')
    const aad = keysAad(v15.in.kdf, v15.in.salt)
    expect(new TextDecoder().decode(aad)).toBe(v15.out.aad)
    const key = await passKey(v15.in.passphrase, fromB64u(v15.in.salt), v15.in.kdf)
    const iv = fromB64u(v15.in.iv)
    const ct = await sealBox(key, iv, aad, utf8(v15.in.plain))
    expect(Buffer.from(ct).toString('base64url')).toBe(v15.out.ct)
    expect(new TextDecoder().decode((await openBox(key, iv, aad, ct))!)).toBe(v15.in.plain)
    expect(await openBox(key, iv, keysAad({ ...v15.in.kdf, t: 4 }, v15.in.salt), ct)).toBeNull()
  })

  test('the recorded file imports into a device of its account', async () => {
    const d = await device()
    const file = JSON.stringify({
      v: 1,
      kdf: v15.in.kdf,
      salt: v15.in.salt,
      iv: v15.in.iv,
      ct: v15.out.ct,
    })
    const out = await importKeys({ ...depsOf(d.mls), kdf: v15.in.kdf }, file, v15.in.passphrase, {
      identityPub: null,
      identitySeq: 0,
    })
    expect(out).toEqual({ epochs: 1, trust: 0, identity: 'none' })
    const db = await openStore(d.scope)
    const keys = await localKeys(db)
    const got = await readExports(db, keys.wrap, 'ab'.repeat(16))
    db.close()
    expect(got.map(e => [e.epoch, e.content[0], e.start, e.end])).toEqual([[4, 0x42, 100, 200]])
  })
})

describe('keys files', () => {
  test('history moves to another device; the account key only when asked', async () => {
    const a = await device()
    const pub = await withKey(a)
    await keep(a.scope)
    const plain = await exportKeys(depsOf(a.mls), PASS, false)
    const sealed = readKeysFile(await textOf(plain))!
    expect(sealed.kdf).toEqual(SMALL)
    expect(JSON.stringify(sealed)).not.toContain('identity')

    const b = await device()
    const account = { identityPub: pub, identitySeq: 1 }
    expect(await importKeys(depsOf(b.mls), await textOf(plain), PASS, account)).toEqual({
      epochs: 4,
      trust: 0,
      identity: 'none',
    })
    expect(await kept(b.scope)).toEqual([
      [0, 1],
      [1, 2],
      [2, 3],
      [3, 4],
    ])
    expect(await b.e.identity()).toBeNull()
    const full = await exportKeys(depsOf(a.mls), PASS, true)
    expect(await importKeys(depsOf(b.mls), await textOf(full), PASS, account)).toEqual({
      epochs: 0,
      trust: 0,
      identity: 'imported',
    })
    expect(await b.e.identity()).toEqual({ pub, seq: 1 })
    expect((await marksOf(b.scope))?.identitySeq).toBe(1)
    expect(await importKeys(depsOf(b.mls), await textOf(full), PASS, account)).toEqual({
      epochs: 0,
      trust: 0,
      identity: 'kept',
    })
  })

  test('a wrong passphrase, another file or another account changes nothing', async () => {
    const a = await device()
    const pub = await withKey(a)
    await keep(a.scope)
    const text = await textOf(await exportKeys(depsOf(a.mls), PASS, true))
    const b = await device()
    const account = { identityPub: pub, identitySeq: 1 }
    const wrong = await refusal(importKeys(depsOf(b.mls), text, `${PASS}!`, account))
    expect(wrong instanceof TransferError && wrong.message).toBe(WRONG_PASS)
    const notKeys = await refusal(importKeys(depsOf(b.mls), '{"v":1}', PASS, account))
    expect(notKeys instanceof TransferError && notKeys.message).toBe(NOT_KEYS)
    const bob = await device('bob')
    const other = await refusal(importKeys(depsOf(bob.mls), text, PASS, account))
    expect(other instanceof TransferError && other.message).toBe(OTHER_ACCOUNT)
    expect(await kept(b.scope)).toEqual([])
    expect(await b.e.identity()).toBeNull()
    const salt = new Uint8Array(16).fill(3)
    const iv = new Uint8Array(12).fill(4)
    const saltText = Buffer.from(salt).toString('base64url')
    const key = await passKey(PASS, salt, SMALL)
    const ct = await sealBox(key, iv, keysAad(SMALL, saltText), utf8('{"v":1}'))
    const odd = JSON.stringify({
      v: 1,
      kdf: SMALL,
      salt: saltText,
      iv: Buffer.from(iv).toString('base64url'),
      ct: Buffer.from(ct).toString('base64url'),
    })
    const damaged = await refusal(importKeys(depsOf(b.mls), odd, PASS, account))
    expect(damaged instanceof TransferError && damaged.message).toBe(DAMAGED_KEYS)
  })

  test('an import never replaces a newer account key or lowers a mark', async () => {
    const a = await device()
    const oldPub = await withKey(a)
    const old = await textOf(await exportKeys(depsOf(a.mls), PASS, true))

    // The account moved on to a key the file doesn't hold.
    const b = await device()
    const newer = await withKey(b, 2)
    expect(
      await importKeys(depsOf(b.mls), old, PASS, { identityPub: newer, identitySeq: 2 })
    ).toEqual({ epochs: 0, trust: 0, identity: 'kept' })
    expect(await b.e.identity()).toEqual({ pub: newer, seq: 2 })

    // A server answering with the old key at its old sequence: this device saw sequence 3.
    const c = await device()
    await c.e.noteMarks(3, 0)
    expect(
      await importKeys(depsOf(c.mls), old, PASS, { identityPub: oldPub, identitySeq: 1 })
    ).toEqual({ epochs: 0, trust: 0, identity: 'kept' })
    expect(await c.e.identity()).toBeNull()
    expect((await marksOf(c.scope))?.identitySeq).toBe(3)
  })

  test('forgetting drops only epochs that ended before the time', async () => {
    const a = await device()
    await keep(a.scope)
    expect(await a.e.forgetBefore(NOW - 1000 + 150)).toBe(1)
    expect((await kept(a.scope)).map(([e]) => e)).toEqual([1, 2, 3])
    expect(await a.e.forgetBefore(NOW + 10_000)).toBe(2)
    expect((await kept(a.scope)).map(([e]) => e)).toEqual([3])
    expect(await a.e.forgetBefore(NOW + 10_000)).toBe(0)
  })
})
