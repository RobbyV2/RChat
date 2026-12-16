// Where a device keeps its end-to-end encryption: one IndexedDB database per account, and the
// non-extractable keys of this browser profile its secrets are sealed with (on a shared computer,
// a key that also needs the session's share). The encryption module reads and writes the records
// through `device_host.ts`; every write asks for strict durability, so a power loss never hands
// back a state older than one the device already used.
import { deleteDB, openDB, type IDBPDatabase } from 'idb'
import { cat, lp } from './bytes'

export const DB_PREFIX = 'rchat_e2ee:'
const VERSION = 3
const STRICT = { durability: 'strict' } as const

// What the page keeps track of for a group: the last handshake read, when the epoch started
// and when this device last committed (server seconds).
export interface GroupMeta {
  gid: string
  epoch: number
  after: number
  at: number
  ownAt: number | null
}

// The highest account values this device has seen from the server for its own account, and
// the newest key backup it saw with the key it is sealed to.
export interface Marks {
  v: 1
  identitySeq: number
  accountAt: number
  backupVersion?: number
  phrasePub?: string
}

export interface LocalKeys {
  wrap: CryptoKey
  hmac: CryptoKey
}

export type E2eeDb = IDBPDatabase

export const dbName = (scope: string) => `${DB_PREFIX}${scope}`

export const openStore = (scope: string): Promise<E2eeDb> =>
  openDB(dbName(scope), VERSION, {
    upgrade(db, from) {
      if (from < 1) {
        db.createObjectStore('meta')
        db.createObjectStore('groups', { keyPath: 'gid' })
        db.createObjectStore('exports', { keyPath: ['gid', 'epoch'] })
      }
      if (from < 2) db.createObjectStore('trust', { keyPath: 'username' })
      if (from < 3) db.createObjectStore('windows', { keyPath: ['gid', 'epoch', 'timer'] })
    },
  })

// Removes everything the device kept for the account.
export const wipe = (scope: string) => deleteDB(dbName(scope))

const tx = <M extends IDBTransactionMode>(db: E2eeDb, stores: string[], mode: M) =>
  db.transaction(stores, mode, STRICT)

const buf = (b: Uint8Array) => b.slice().buffer

// The device's wrapping key (non-extractable AES-GCM) and its HMAC key `device_wrap_key`.
export const wrapKey = async (): Promise<LocalKeys> => ({
  wrap: await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, [
    'encrypt',
    'decrypt',
  ]),
  hmac: await crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, false, ['sign']),
})

// The key a shared computer's device seals with: HMAC(device_wrap_key, lp("rchat shared local
// v1") || share || 0x01), imported as a non-extractable AES-GCM key. Without the session's
// share it can't be made again.
export const sharedLocalKey = async (hmac: CryptoKey, share: Uint8Array): Promise<CryptoKey> => {
  const raw = new Uint8Array(
    await crypto.subtle.sign(
      'HMAC',
      hmac,
      buf(cat(lp('rchat shared local v1'), share, new Uint8Array([1])))
    )
  )
  return crypto.subtle.importKey('raw', buf(raw), { name: 'AES-GCM' }, false, [
    'encrypt',
    'decrypt',
  ])
}

// The local keys, made the first time.
export const localKeys = async (db: E2eeDb, make = wrapKey): Promise<LocalKeys> => {
  const have = (await tx(db, ['meta'], 'readonly').objectStore('meta').get('keys')) as
    LocalKeys | undefined
  if (have) return have
  const made = await make()
  const t = tx(db, ['meta'], 'readwrite')
  const meta = t.objectStore('meta')
  const raced = (await meta.get('keys')) as LocalKeys | undefined
  if (!raced) await meta.put(made, 'keys')
  await t.done
  return raced ?? made
}
