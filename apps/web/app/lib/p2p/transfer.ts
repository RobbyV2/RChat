import { hkdf } from '../crypto/kdf'
import { mayKeepCopy } from './disappear'
import {
  hasPostImage,
  newerProfileObject,
  sealImages,
  transferableObject,
} from './profile_posts/records'
import { isShortId } from './state'
import { isRecord } from '../bytes'
import { argon2id } from '../crypto/kdf'
import { ready } from '../crypto/load'
import {
  answer,
  core,
  ready as coreReady,
  loaded as coreLoaded,
  type MoveFrameCore,
  type MoveFileCore,
} from './core_load'
import { rulesBase } from '../perms_load'
import type { KdfJob, KdfReply } from './kdf_job'
import {
  b64u,
  bytesOf,
  canonical,
  concat,
  equalBytes,
  fromB64u,
  nfc,
  randomBytes,
  utf8,
} from './canonical'
import { isKeyId, keyId, newKeyPair, verifyProfile, type KeyPair } from './keys'
import {
  mergeCerts,
  mergeContact,
  mergeRevocations,
  visibleContacts,
  type Contact,
} from './contacts'
import {
  blankRoom,
  insertInto,
  countOf,
  moveCounts,
  SERVER_ACL,
  SERVER_TOTAL,
  SERVER_TOTAL_BYTES,
  storedSize,
  stripped,
  TOTAL,
  TOTAL_BYTES,
  type InsertTx,
} from './dag'
import type {
  BlobRecord,
  EventRecord,
  OutboxRecord,
  P2pDatabase,
  RoomRecord,
  SelfRecord,
  StoreName,
} from './db'
import {
  dbVersion,
  hasSecrets,
  SEARCH_META,
  SEARCH_STALE,
  serverWire,
  withFiles,
  withoutSecrets,
} from './db'
import { filesOf, isEventId, LIMITS as EV } from './content'
import { buildEvent, claimedId, type Wire } from './event_v1'
import { claimedId2 } from './event_v2'
import { fingerprint } from './keys'
import { hashPages, partRange, readBlock } from './blobs'
import { sealsFile, storedPart } from './sealed_files'
import { BLOCK, blockCount, digest } from './hashing'
import { LOCAL, type Local } from './limits'
import { DEVICE_META, sealingOf } from './sealed_db'
import { NEUTRAL_TYPE, safeType, SNIFF_BYTES } from '../sniff'
import { IV_BYTES, SALT_BYTES, type Kdf, type P2pSection } from './section'
import { time } from '../platform/time'
import { anything, parseJson } from '../schema'

// Moving P2P to another device: every store except the excluded ones is dumped
// as JSON lines, deflated, and sealed with AES-256-GCM under a key from Argon2id over a
// passphrase. Account backups bind the sealed section to the site, owner, key and version.
//
// Importing writes everything in one IndexedDB transaction (aborted on any error, so nothing
// is half written) and then, on a new device, makes a new device key: the identity signs its
// cert and a revocation of the old one, and a `move` event on top of every room's heads vouches
// for the history the old device signed.

export { type Kdf, type P2pSection } from './section'

// The search index is rebuilt; meta holds counters and flags of this browser only. Files never
// go into the dump: when the user asks for them, they follow it in the `.rchat` file, streamed
// (see `writeFiles`). Scheduled messages stay on the device that sends them, so no two devices
// send one. Reports stay in the inbox of the device that took them.
export const EXCLUDED: ReadonlySet<string> = new Set([
  'blobs',
  'blob_parts',
  'blob_hashes',
  'search',
  'meta',
  'scheduled',
  'reports',
])

// The estimate and the encrypted export must use exactly the same set of files.
async function exportFiles(db: P2pDatabase) {
  const files: BlobRecord[] = []
  // Observe the references and their files together. A concurrent expiry
  // must not make yesterday's timed upload look like an unattached file.
  const tx = db.transaction(['blobs', 'events'])
  const events = tx.objectStore('events')
  const get = (id: string) => events.get(id)
  for (const rec of await tx.objectStore('blobs').getAll()) {
    if (!rec.done) continue
    const refs = await events.index('att').getAll(rec.h)
    let keep = !refs.length || !!rec.pic?.length
    for (const r of refs) {
      if (keep) break
      if (!r.redacted && !r.purged) keep = r.layer !== 'c' || (await mayKeepCopy(r, get))
    }
    if (keep) files.push(rec)
  }
  await tx.done
  return files
}

const totalBytes = (files: BlobRecord[]) => files.reduce((n, r) => n + r.size, 0)
export const filesSize = async (db: P2pDatabase) => totalBytes(await exportFiles(db))

// limits.ts `transfer` (the passphrase's KDF, the shortest passphrase, what a dump may inflate
// to, the imports remembered, header sizes and the largest file an import takes), with `contacts`
// for the contacts a file brings and `dag` for the conversations it stores into.
export type TransferLimits = Pick<Local, 'transfer' | 'contacts' | 'dag'>
type Tl = Local['transfer']

// Desktop finishes in about a second, a mid-range phone in two to three. Files say which
// parameters they used; unlocking refuses anything below the minimum or above the maximum.
export const kdfFor = (t: Tl, mobile: boolean): Kdf =>
  mobile
    ? { alg: 'argon2id', m: t.kdfMobileM, t: t.kdfMobileT, p: t.kdfMobileP }
    : { alg: 'argon2id', m: t.kdfDesktopM, t: t.kdfDesktopT, p: t.kdfDesktopP }

export const kdfBounds = (t: Tl): KdfBounds => ({
  min: { m: t.kdfMinM, t: t.kdfMinT, p: t.kdfMinP },
  max: { m: t.kdfMaxM, t: t.kdfMaxT, p: t.kdfMaxP },
})

// Shown while the passphrase key is being made, once that has run `SLOW_AFTER` ms.
export const SLOW_KDF = 'This can take a minute or two on this device.'
export const SLOW_AFTER = 2000

export const WRONG_PASS = 'Wrong passphrase, or the file was changed'
export const WEAK_KDF = "This file's encryption settings are too weak. Export it again."
export const HEAVY_KDF = 'This file needs more memory to unlock than this device allows.'
export const DAMAGED_DUMP = 'The P2P data in this file is damaged'
export const NEWER_DUMP = 'This P2P data is from a newer version. Update and try again'
export const CHANGED = 'P2P data in this browser changed. Unlock the file again.'
export const MOVED_DUMP =
  'This file is from a browser that already moved. Export from the new device.'
export const MOVED_EXPORT =
  'Your P2P identity moved to another device. Export from that device instead.'
export const IMPORTED_HERE =
  'This file was already imported in this browser. Export again from the device you use now.'

export class TransferError extends Error {}

// The user stopped the key derivation.
export class Cancelled extends TransferError {
  constructor() {
    super('Cancelled')
  }
}

// `work`, with `late(true)` once it has run `after` ms and `late(false)` when it ends.
export const whileSlow = async <T>(
  work: Promise<T>,
  late: (on: boolean) => void,
  after = SLOW_AFTER
): Promise<T> => {
  const timer = time().after(after, () => late(true))
  try {
    return await work
  } finally {
    timer()
    late(false)
  }
}

// `signal` stops the key while it is being made.
export interface KdfWatch {
  signal?: AbortSignal
}

const AAD_TAG = 'rchat-p2p-transfer1\0'

export const defaultKdf = (t: Tl = LOCAL.transfer): Kdf =>
  kdfFor(t, typeof matchMedia === 'function' && matchMedia('(pointer: coarse)').matches)

// ----- Passphrase -----

export const passLength = (p: string) => Array.from(nfc(p)).length

export const passProblem = (
  pass: string,
  again: string,
  t: Pick<Tl, 'passMin'> = LOCAL.transfer
): string | null =>
  passLength(pass) < t.passMin
    ? `Use at least ${t.passMin} characters`
    : nfc(pass) !== nfc(again)
      ? "The passphrases don't match"
      : null

// A rough hint, not a promise: length counts most, then mixing kinds of characters or words.
export const passStrength = (
  p: string,
  t: Pick<Tl, 'passMin'> = LOCAL.transfer
): { score: 0 | 1 | 2 | 3; label: string } => {
  const n = passLength(p)
  const kinds = [/\p{Ll}/u, /\p{Lu}/u, /\p{N}/u, /[^\p{L}\p{N}\s]/u].filter(r => r.test(p)).length
  const words = p.trim().split(/\s+/).filter(Boolean).length
  const distinct = new Set(Array.from(p.toLowerCase())).size
  let score: 0 | 1 | 2 | 3 =
    n < t.passMin
      ? 0
      : n >= 20 || (n >= 14 && (kinds >= 3 || words >= 4))
        ? 3
        : n >= 14 || kinds >= 3 || words >= 3
          ? 2
          : 1
  if (score > 1 && distinct < 6) score = 1
  const label = ['Too short', 'Weak: add more words', 'Fair', 'Strong'][score]
  return { score, label }
}

// ----- Encryption -----

// What a passphrase-sealed file binds besides its text: what it is (`tag`), its key's
// parameters and salt.
export const passAad = (tag: string, kdf: Kdf, salt: string) =>
  utf8(`${tag}${canonical({ v: 1, kdf, salt })}`)

export interface BackupBinding {
  site: string
  username: string
  ik: string
  version: number
}

const aad = (kdf: Kdf, salt: string, backup?: BackupBinding) => {
  if (backup) return passAad(`rchat-p2p-backup1\0${canonical(backup)}\0`, kdf, salt)
  // The standalone passphrase helpers also open a section before a device has
  // loaded P2P, including where WebAssembly is unavailable.
  if (!coreLoaded()) return passAad(AAD_TAG, kdf, salt)
  const bytes = core().moveSectionAad(JSON.stringify(kdf), salt)
  if (!bytes) throw new TransferError(DAMAGED_DUMP)
  return bytes
}

// The worker could not be started; the page does the work itself.
class NoWorker extends Error {}

export type KdfSpawn = () => Worker

const kdfWorker: KdfSpawn = () =>
  new Worker(new URL('./p2p.worker.ts', import.meta.url), { type: 'module' })

const inWorker = (
  spawn: KdfSpawn,
  password: Uint8Array,
  salt: Uint8Array,
  kdf: Pick<Kdf, 'm' | 't' | 'p'>,
  { signal }: KdfWatch
) =>
  new Promise<Uint8Array>((done, fail) => {
    if (signal?.aborted) return fail(new Cancelled())
    let w: Worker
    try {
      w = spawn()
    } catch {
      return fail(new NoWorker())
    }
    const end = () => {
      w.terminate()
      signal?.removeEventListener('abort', stop)
    }
    const stop = () => {
      end()
      fail(new Cancelled())
    }
    signal?.addEventListener('abort', stop)
    w.onmessage = (e: MessageEvent<KdfReply>) => {
      const m = e.data
      end()
      if ('key' in m) done(m.key)
      else fail(new Error(m.err))
    }
    w.onerror = () => {
      end()
      fail(new NoWorker())
    }
    const job: KdfJob = {
      id: 1,
      kdf: { password, salt, m: kdf.m, t: kdf.t, p: kdf.p },
      base: rulesBase(),
    }
    w.postMessage(job)
  })

// Where no worker starts: on the page, in one step.
const onPage = async (
  password: Uint8Array,
  salt: Uint8Array,
  kdf: Pick<Kdf, 'm' | 't' | 'p'>,
  { signal }: KdfWatch
) => {
  await ready()
  if (signal?.aborted) throw new Cancelled()
  return argon2id(password, salt, kdf.m, kdf.t, kdf.p, 32)
}

// The passphrase key (argon2id, through the crypto module): in a worker, so the page stays
// usable and the work can be stopped at once; on the page itself where there is no worker.
export const passwordKey = (
  password: Uint8Array,
  salt: Uint8Array,
  kdf: Pick<Kdf, 'm' | 't' | 'p'>,
  watch: KdfWatch = {},
  spawn: KdfSpawn | null = typeof window === 'undefined' || typeof Worker === 'undefined'
    ? null
    : kdfWorker
): Promise<Uint8Array> =>
  spawn
    ? inWorker(spawn, password, salt, kdf, watch).catch((e: unknown) => {
        if (e instanceof NoWorker) return onPage(password, salt, kdf, watch)
        throw e
      })
    : onPage(password, salt, kdf, watch)

const deriveRaw = async (pass: string, salt: Uint8Array, kdf: Kdf, watch?: KdfWatch) => {
  if (watch?.signal?.aborted) throw new Cancelled()
  const password = utf8(nfc(pass))
  try {
    return await passwordKey(password, salt, kdf, watch)
  } finally {
    password.fill(0)
  }
}

const aesKey = (raw: Uint8Array) =>
  crypto.subtle.importKey('raw', raw as BufferSource, 'AES-GCM', false, ['encrypt', 'decrypt'])

// The AES-256-GCM key of passphrase `pass` with `salt` and `kdf`, not extractable. A key that
// can't be made (mostly Argon2 failing to get its memory) is `HEAVY_KDF`.
export const passKey = async (pass: string, salt: Uint8Array, kdf: Kdf, watch?: KdfWatch) => {
  let raw: Uint8Array
  try {
    raw = await deriveRaw(pass, salt, kdf, watch)
  } catch (e) {
    throw e instanceof TransferError ? e : new TransferError(HEAVY_KDF)
  }
  try {
    return await aesKey(raw)
  } finally {
    raw.fill(0)
  }
}

// The key for the files that follow a dump: from the same passphrase key, with its own salt.
const filesKeyOf = async (raw: Uint8Array, salt: Uint8Array) => {
  const k = hkdf('sha256', raw, salt, utf8(FILES_INFO), 32)
  try {
    return await aesKey(k)
  } finally {
    k.fill(0)
  }
}

const sectionKeys = async (
  pass: string,
  salt: string,
  kdf: Kdf,
  filesSalt?: Uint8Array,
  watch?: KdfWatch
) => {
  const raw = await deriveRaw(pass, fromB64u(salt), kdf, watch)
  try {
    const key = await aesKey(raw)
    const files = filesSalt ? await filesKeyOf(raw, filesSalt) : null
    return { key, files }
  } finally {
    raw.fill(0)
  }
}

// Where the key of a transfer comes from: a passphrase the person types, stretched with `kdf`,
// or 32 bytes two paired devices already share.
export type KeySource =
  { from: 'passphrase'; pass: string; kdf: Kdf } | { from: 'pairing'; raw: Uint8Array }

// The key for the files of the dump `id` under a pairing's bytes, with a fresh salt. The sender
// makes it; the receiver makes the same from the files header (`pairingFilesKeyFor`).
export const pairingFilesKey = async (raw: Uint8Array, id: string): Promise<FilesKey> => {
  const salt = randomBytes(SALT_BYTES)
  return { id, salt: b64u(salt), key: await filesKeyOf(raw, salt) }
}

export const pairingFilesKeyFor = async (raw: Uint8Array, head: FilesHead): Promise<FilesKey> => {
  const salt = bytesOf(head.salt, SALT_BYTES)
  if (!salt) throw new TransferError(DAMAGED_DUMP)
  return { id: head.id, salt: head.salt, key: await filesKeyOf(raw, salt) }
}

// The dump and, when asked, the key for its files, under a key source. A passphrase seals the
// dump into a section; paired devices send the dump's bytes over their own sealed channel.
export const exportUnder = async (
  db: P2pDatabase,
  source: KeySource,
  files: boolean,
  now = time().now(),
  watch?: KdfWatch
): Promise<
  | { from: 'passphrase'; section: P2pSection; files: FilesKey | null }
  | { from: 'pairing'; dump: Uint8Array; id: string; files: FilesKey | null }
> => {
  if (source.from === 'passphrase') {
    if (!files)
      return {
        from: 'passphrase',
        section: await exportP2p(db, source.pass, source.kdf, now, watch),
        files: null,
      }
    return {
      from: 'passphrase',
      ...(await exportP2pWithFiles(db, source.pass, source.kdf, now, watch)),
    }
  }
  const id = b64u(randomBytes(16))
  return {
    from: 'pairing',
    dump: await dumpBytes(db, now, { id }),
    id,
    files: files ? await pairingFilesKey(source.raw, id) : null,
  }
}

// Seals the dump; with `filesSalt`, also gives the key for the files that follow it.
const sealWith = async (
  plain: Uint8Array,
  pass: string,
  kdf: Kdf,
  filesSalt?: Uint8Array,
  watch?: KdfWatch,
  backup?: BackupBinding
) => {
  const salt = b64u(randomBytes(SALT_BYTES))
  const iv = randomBytes(IV_BYTES)
  const { key, files } = await sectionKeys(pass, salt, kdf, filesSalt, watch)
  const ct = await crypto.subtle.encrypt(
    {
      name: 'AES-GCM',
      iv: iv as BufferSource,
      additionalData: aad(kdf, salt, backup) as BufferSource,
    },
    key,
    plain as BufferSource
  )
  const section: P2pSection = {
    v: 1,
    kdf: { ...kdf },
    salt,
    iv: b64u(iv),
    ct: b64u(new Uint8Array(ct)),
  }
  return { section, files }
}

export const seal = async (
  plain: Uint8Array,
  pass: string,
  kdf: Kdf,
  watch?: KdfWatch
): Promise<P2pSection> => (await sealWith(plain, pass, kdf, undefined, watch)).section

export interface KdfBounds {
  min: { m: number; t: number; p: number }
  max: { m: number; t: number; p: number }
}

export const checkKdf = (kdf: Kdf, bounds: KdfBounds = kdfBounds(LOCAL.transfer)) => {
  const { min, max } = bounds
  if (kdf.m < min.m || kdf.t < min.t || kdf.p < min.p) throw new TransferError(WEAK_KDF)
  if (kdf.m > max.m || kdf.t > max.t || kdf.p > max.p) throw new TransferError(HEAVY_KDF)
}

export const open = async (sec: P2pSection, pass: string, bounds?: KdfBounds, watch?: KdfWatch) =>
  (await openWith(sec, pass, bounds, undefined, watch)).plain

const openWith = async (
  sec: P2pSection,
  pass: string,
  bounds?: KdfBounds,
  filesSalt?: Uint8Array,
  watch?: KdfWatch,
  backup?: BackupBinding
) => {
  checkKdf(sec.kdf, bounds)
  let iv: Uint8Array
  let ct: Uint8Array
  try {
    iv = fromB64u(sec.iv)
    ct = fromB64u(sec.ct)
  } catch {
    throw new TransferError(DAMAGED_DUMP)
  }
  const { key, files } = await sectionKeys(pass, sec.salt, sec.kdf, filesSalt, watch).catch(
    (e: unknown) => {
      // Mostly Argon2 failing to get its memory on a small device.
      throw e instanceof TransferError ? e : new TransferError(HEAVY_KDF)
    }
  )
  try {
    const plain = new Uint8Array(
      await crypto.subtle.decrypt(
        {
          name: 'AES-GCM',
          iv: iv as BufferSource,
          additionalData: aad(sec.kdf, sec.salt, backup) as BufferSource,
        },
        key,
        ct as BufferSource
      )
    )
    return { plain, files }
  } catch {
    throw new TransferError(WRONG_PASS)
  }
}

// ----- Dump -----

export interface Row {
  value: unknown
  // Only for stores without a key path.
  key?: IDBValidKey
}

export interface Dump {
  // Random per export: an import records it, so the same file never makes a second device.
  id: string
  schema: number
  at: number
  self: SelfRecord
  stores: Map<string, Row[]>
  // Records dropped because they were malformed.
  skipped: number
}

// Bytes and blobs become tagged objects (keys `$b`, `$blob`). Any other key that starts with `$`
// gets one more, so stored data can never pass for a tag.
const tags = new WeakSet<object>()

const escaped = (v: Record<string, unknown>) => {
  const out: Record<string, unknown> = {}
  for (const [k, x] of Object.entries(v)) out[k.startsWith('$') ? `$${k}` : k] = x
  return out
}

const pack = (_k: string, v: unknown) =>
  v instanceof Uint8Array
    ? { $b: b64u(v) }
    : v instanceof ArrayBuffer
      ? { $b: b64u(new Uint8Array(v)) }
      : isRecord(v) && !tags.has(v) && Object.keys(v).some(k => k.startsWith('$'))
        ? escaped(v)
        : v

const hasBlob = (v: unknown): boolean =>
  typeof Blob !== 'undefined' &&
  (v instanceof Blob ||
    (Array.isArray(v)
      ? v.some(hasBlob)
      : isRecord(v) && !(v instanceof Uint8Array) && Object.values(v).some(hasBlob)))

const unblob = async (v: unknown): Promise<unknown> => {
  if (!hasBlob(v)) return v
  if (v instanceof Blob) {
    const tag = { $blob: b64u(new Uint8Array(await v.arrayBuffer())), type: v.type }
    tags.add(tag)
    return tag
  }
  if (Array.isArray(v)) return Promise.all(v.map(unblob))
  const out: Record<string, unknown> = {}
  for (const [k, x] of Object.entries(v as Record<string, unknown>)) out[k] = await unblob(x)
  return out
}

const revive = (_k: string, v: unknown) => {
  if (!isRecord(v)) return v
  const keys = Object.keys(v)
  if (keys.length === 1 && typeof v.$b === 'string') return fromB64u(v.$b)
  if (keys.length === 2 && typeof v.$blob === 'string' && typeof v.type === 'string')
    return new Blob([fromB64u(v.$blob) as BlobPart], { type: v.type })
  if (!keys.some(k => k.startsWith('$'))) return v
  const out: Record<string, unknown> = {}
  for (const [k, x] of Object.entries(v)) out[k.startsWith('$$') ? k.slice(1) : k] = x
  return out
}

interface LooseStore {
  keyPath: string | string[] | null
  getAll: () => Promise<unknown[]>
  getAllKeys: () => Promise<IDBValidKey[]>
  get: (key: IDBValidKey) => Promise<unknown>
  put: (value: unknown, key?: IDBValidKey) => Promise<IDBValidKey>
  clear: () => Promise<void>
}

interface LooseTx {
  objectStore: (name: string) => LooseStore
  done: Promise<void>
  abort: () => void
}

const storeNames = (db: P2pDatabase) => Array.from(db.objectStoreNames) as string[]

// Every store except the excluded ones, read in one transaction (a consistent snapshot).
export const readStores = async (db: P2pDatabase, skip: ReadonlySet<string> = new Set()) => {
  const names = storeNames(db).filter(n => !EXCLUDED.has(n) && !skip.has(n))
  const tx = db.transaction(names as StoreName[], 'readonly') as unknown as LooseTx
  const out = new Map<string, Row[]>()
  for (const n of names) {
    const st = tx.objectStore(n)
    const read = await st.getAll()
    // An event stored sealed that didn't open here has nothing to carry.
    const values =
      n === 'events' || n === 'letters_objects'
        ? read.filter(v => !(v as EventRecord).unreadable)
        : read
    const keys = st.keyPath === null ? await st.getAllKeys() : null
    out.set(
      n,
      values.map((value, i) => (keys ? { value, key: keys[i] } : { value }))
    )
  }
  await tx.done
  const objects = out.get('letters_objects')
  if (objects) {
    const self = out.get('self')?.[0]?.value as SelfRecord | undefined
    const owner = self ? keyId(self.ik.pk) : null
    out.set(
      'letters_objects',
      objects.filter(r => transferableObject(r.value, owner))
    )
  }
  return out
}

export const dumpBytes = async (
  db: P2pDatabase,
  now = time().now(),
  opts: { id?: string; expectedKey?: string; contactsOnly?: boolean } = {}
): Promise<Uint8Array> => {
  const skip = opts.contactsOnly
    ? new Set(storeNames(db).filter(n => n !== 'self' && n !== 'contacts'))
    : undefined
  const stores = await readStores(db, skip)
  // A device transfer is a durable copy. Retain the chain links, never transfer a
  // disappearing body, even when the export happens before it is due.
  const omitted = new Set<string>()
  const events = stores.get('events') ?? []
  const byId = new Map(
    events.map(({ value }) => {
      const r = value as EventRecord
      return [r.id, r] as const
    })
  )
  const get = async (id: string) => byId.get(id)
  for (const row of events) {
    const e = row.value as EventRecord
    if (e.layer !== 'c' || (await mayKeepCopy(e, get))) continue
    omitted.add(e.id)
    row.value = { ...stripped(e), purged: true, expired: true }
  }
  // A sealed event this browser could not read also leaves no pending send.
  if (stores.has('outbox'))
    stores.set(
      'outbox',
      (stores.get('outbox') ?? []).filter(r => {
        const { id } = r.value as OutboxRecord
        return byId.has(id) && !omitted.has(id)
      })
    )
  const self = stores.get('self')?.[0]?.value as SelfRecord | undefined
  if (!self) throw new TransferError('No P2P identity here')
  if (opts.expectedKey && keyId(self.ik.pk) !== opts.expectedKey) throw new TransferError(CHANGED)
  if (self.moved || !hasSecrets(self)) throw new TransferError(MOVED_EXPORT)
  const id = opts.id ?? b64u(randomBytes(16))
  let buf = core().moveDumpHeader(id, now)
  if (!buf) throw new TransferError(DAMAGED_DUMP)
  const cs = new CompressionStream('deflate-raw')
  const result = new Response(cs.readable).arrayBuffer()
  const w = cs.writable.getWriter()
  const enc = new TextEncoder()
  for (const [name, rows] of stores)
    for (const r of rows) {
      const value = await unblob(r.value)
      const line = r.key === undefined ? [name, value] : [name, value, r.key]
      buf += `${JSON.stringify(line, pack)}\n`
      if (buf.length >= 1 << 16) {
        await w.write(enc.encode(buf))
        buf = ''
      }
    }
  if (buf) await w.write(enc.encode(buf))
  await w.close()
  return new Uint8Array(await result)
}

const hasKeys = (x: unknown): x is KeyPair =>
  isRecord(x) && x.pk instanceof Uint8Array && x.sk instanceof Uint8Array

export const isSelf = (x: unknown): x is SelfRecord => {
  if (!isRecord(x) || !hasKeys(x.ik) || !hasKeys(x.dk)) return false
  const facts = {
    id: x.id,
    ik: keyId(x.ik.pk),
    dk: keyId(x.dk.pk),
    created: x.created,
    moved: x.moved,
    cert: x.cert,
    certs: x.certs,
    revocations: x.revocations,
    profile: x.profile,
  }
  return core().validMoveIdentity(x.ik.sk, x.dk.sk, JSON.stringify(facts))
}

// A DM row holds a v1 event of its room; a server row a v2 event of its server (its genesis is
// the server).
const isEventRow = (x: unknown): x is EventRecord => {
  if (
    !isRecord(x) ||
    typeof x.id !== 'string' ||
    typeof x.room !== 'string' ||
    !Number.isSafeInteger(x.receivedAt) ||
    !Number.isSafeInteger(x.depth) ||
    !isRecord(x.wire) ||
    !isRecord(x.wire.ev)
  )
    return false
  const ev = x.wire.ev
  if (ev.v === 2)
    return (
      (ev.srv === x.room || (ev.t === 'genesis' && x.id === x.room)) && claimedId2(x.wire) === x.id
    )
  return ev.room === x.room && ev.depth === x.depth && claimedId(x.wire) === x.id
}

const isHead = (h: unknown) =>
  isRecord(h) && isEventId(h.id) && Number.isSafeInteger(h.depth) && (h.depth as number) >= 0

const isRoomRow = (x: unknown, lim: TransferLimits): x is RoomRecord =>
  isRecord(x) &&
  typeof x.id === 'string' &&
  ((x.kind === 'dm' && isKeyId(x.peer)) || (x.kind === 'server' && x.peer === '')) &&
  Array.isArray(x.heads) &&
  x.heads.length <= lim.transfer.headsMax &&
  x.heads.every(isHead) &&
  Array.isArray(x.missing)

const isContactRow = (x: unknown): x is Contact =>
  isRecord(x) &&
  isKeyId(x.ik) &&
  typeof x.name === 'string' &&
  Array.isArray(x.certs) &&
  Array.isArray(x.revocations) &&
  Array.isArray(x.intros) &&
  ['outgoing', 'incoming', 'mutual', 'blocked'].includes(x.state as string)

// A contact keeps only the devices and profile its identity signed.
const cleanContact = (c: Contact, lim: TransferLimits['contacts']): Contact => {
  const kept = lim.certsKept
  const revocations = mergeRevocations([], c.revocations.slice(0, kept * 2), c.ik, lim)
  return {
    ...c,
    revocations,
    certs: mergeCerts([], c.certs.slice(0, kept), c.ik, revocations, lim),
    profile: c.profile && verifyProfile(c.profile, c.ik) ? c.profile : null,
  }
}

const isOutboxRow = (x: unknown): x is OutboxRecord =>
  isRecord(x) && typeof x.id === 'string' && Array.isArray(x.deliveredTo)

const ROW_CHECKS: Record<string, (x: unknown, lim: TransferLimits) => boolean> = {
  events: isEventRow,
  rooms: isRoomRow,
  contacts: isContactRow,
  outbox: isOutboxRow,
}

// What a stored event says about its files is derived from its content, never taken from a file.
const cleanEvent = (e: EventRecord): EventRecord => {
  const v2 = (e.wire.ev as { v?: unknown }).v === 2
  const atts = e.redacted ? [] : filesOf(e.type, e.wire.c)
  const out = withFiles(e, atts)
  const marks = serverMarks(e)
  for (const k of ['chan', 'layer', 'dev', 'dseq', 'aseq', 'acl', 'imp'] as const) delete out[k]
  if (v2) {
    Object.assign(out, marks)
    const { ev, c } = serverWire(out)
    if (ev.L === 'c') {
      if (!Number.isSafeInteger(out.disappearAt)) delete out.disappearAt
      // Only a stripped delivery can retain an exported receipt. The evaluator
      // reconstructs every intact delivery and edit from the signed original.
      if (c || ev.t !== 'fcopy' || !out.expired || !isEventId(out.copyReceipt))
        delete out.copyReceipt
      if (c) {
        delete out.expired
        delete out.target
        delete out.thread
        if (typeof c.target === 'string') out.target = c.target
        if (ev.t === 'msg' && isEventId(c.thread)) out.thread = c.thread
      }
    }
  }
  return out
}

type Marks = Pick<EventRecord, 'chan' | 'layer' | 'dev' | 'dseq' | 'aseq' | 'acl'>

// What a server event is indexed by (its layer, channel, device and seq), from the event itself,
// and the admission record the exporting device stored (the importing evaluator reads it if its
// version and shape check out and a sample of them matches their evaluation, acl_room.ts).
const serverMarks = (e: EventRecord): Marks => {
  const w = serverWire(e)
  const out: Marks = {}
  if ((w.ev as { v?: unknown }).v !== 2) return out
  out.layer = w.ev.L === 'c' ? 'c' : 'a'
  out.dev = w.ev.dev
  out.dseq = w.ev.seq
  const ch = (w.c as { ch?: unknown } | null)?.ch
  if (out.layer === 'c') {
    if (typeof ch === 'string') out.chan = ch
    // A timed copy's header keeps its deduplication receipt in the channel index.
    else if (!w.c && e.expired === true && isShortId(e.chan)) out.chan = e.chan
  }
  if (out.layer === 'a' && Number.isSafeInteger(e.aseq) && isRecord(e.acl)) {
    out.aseq = e.aseq
    out.acl = e.acl
  }
  return out
}

// A server event merged into this device's copy of the server: stored as it came, without the
// other device's admission order and record; on start it is checked and decided like one from a
// peer (server.ts load).
const putServerRow = async (tx: LooseTx, e: EventRecord) => {
  const { aseq: _a, acl: _r, ...row } = { ...e, imp: true as const }
  const rooms = tx.objectStore('rooms')
  const r = (await rooms.get(e.room)) as RoomRecord | undefined
  if (!r) return
  const size = storedSize(e.wire)
  const seq = r.lastSeq + 1
  await tx.objectStore('events').put({ ...row, seq })
  const meta = tx.objectStore('meta') as unknown as Parameters<typeof moveCounts>[0]
  await rooms.put(await moveCounts(meta, { ...r, lastSeq: seq }, { ...countOf(e), bytes: size }))
}

// Reads the inflated lines one at a time, so memory goes to the records, never to one huge
// string.
export const parseDump = async (bytes: Uint8Array, lim: TransferLimits = LOCAL): Promise<Dump> => {
  // A fresh device checks the file's schema before it opens its first local database.
  await coreReady()
  const max = lim.transfer.dumpMax
  const damaged = () => new TransferError(DAMAGED_DUMP)
  const reader = new Blob([bytes as BlobPart])
    .stream()
    .pipeThrough(new DecompressionStream('deflate-raw'))
    .getReader()
  const decoder = new (core().MoveDump)(max)
  const stores = new Map<string, Row[]>()
  let header: string | undefined
  const line = (text: string) => {
    const read = parseJson(text, anything, revive)
    if (!read.ok) throw damaged()
    const x = read.value
    if (!Array.isArray(x) || (x.length !== 2 && x.length !== 3) || typeof x[0] !== 'string')
      throw damaged()
    const rows = stores.get(x[0]) ?? []
    rows.push(x.length === 3 ? { value: x[1], key: x[2] as IDBValidKey } : { value: x[1] })
    stores.set(x[0], rows)
  }
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      const text = decoder.chunk(value)
      if (text === undefined) throw decoder.newer() ? new TransferError(NEWER_DUMP) : damaged()
      // Rust returns only whole, UTF-8 checked lines. Reconstruct Blob and byte
      // values at the IndexedDB boundary, one row at a time.
      let at = 0
      while (at < text.length) {
        const nl = text.indexOf('\n', at)
        if (nl < 0) throw damaged()
        line(text.slice(at, nl))
        at = nl + 1
      }
    }
    header = decoder.finish()
  } catch (e) {
    throw e instanceof TransferError ? e : damaged()
  } finally {
    decoder.free()
    void reader.cancel().catch(() => {})
  }
  if (!header) throw damaged()
  const selfRows = stores.get('self') ?? []
  const self = selfRows[0]?.value
  if (selfRows.length === 1 && isRecord(self) && self.moved) throw new TransferError(MOVED_DUMP)
  if (selfRows.length !== 1 || !isSelf(self)) throw damaged()
  let skipped = 0
  const owner = keyId(self.ik.pk)
  for (const [name, rows] of stores) {
    if (name !== 'letters_objects' && !Object.hasOwn(ROW_CHECKS, name)) continue
    const ok =
      name === 'letters_objects' ? (x: unknown) => transferableObject(x, owner) : ROW_CHECKS[name]
    const kept = rows.filter(r => ok(r.value, lim))
    skipped += rows.length - kept.length
    stores.set(
      name,
      name === 'contacts'
        ? kept.map(r => ({ ...r, value: cleanContact(r.value as Contact, lim.contacts) }))
        : name === 'events'
          ? kept.map(r => ({ ...r, value: cleanEvent(r.value as EventRecord) }))
          : kept
    )
  }
  const { id, schema, at } = answer<Pick<Dump, 'id' | 'schema' | 'at'>>(header)
  return { id, schema, at, self, stores, skipped }
}

export const rowsOf = (dump: Dump, store: string) => dump.stores.get(store) ?? []

export interface Summary {
  ik: string
  fingerprint: string
  name: string
  contacts: number
  rooms: number
  messages: number
}

export const summarize = (dump: Dump): Summary => {
  const ik = keyId(dump.self.ik.pk)
  const contacts = rowsOf(dump, 'contacts').map(r => r.value as Contact)
  return {
    ik,
    fingerprint: fingerprint(ik),
    name: dump.self.profile.name,
    contacts: visibleContacts(contacts).length,
    rooms: rowsOf(dump, 'rooms').length,
    messages: rowsOf(dump, 'events').filter(r => {
      const e = r.value as EventRecord
      return e.type === 'msg' && !e.redacted
    }).length,
  }
}

export const summaryText = (s: Summary) => {
  const n = (x: number, one: string, many = `${one}s`) =>
    `${x.toLocaleString('en-US')} ${x === 1 ? one : many}`
  return `Identity ${s.fingerprint}, ${n(s.contacts, 'contact')}, ${n(s.rooms, 'room')}, ${n(
    s.messages,
    'message'
  )}`
}

// ----- Export -----

export const exportP2p = async (
  db: P2pDatabase,
  pass: string,
  kdf: Kdf = defaultKdf(),
  now = time().now(),
  watch?: KdfWatch
) => seal(await dumpBytes(db, now), pass, kdf, watch)

export const sealBackup = async (
  bytes: Uint8Array,
  pass: string,
  kdf: Kdf,
  binding: BackupBinding,
  signal: AbortSignal
) => (await sealWith(bytes, pass, kdf, undefined, { signal }, binding)).section

// The same, plus the key for writing the files after it into the `.rchat` file.
export const exportP2pWithFiles = async (
  db: P2pDatabase,
  pass: string,
  kdf: Kdf = defaultKdf(),
  now = time().now(),
  watch?: KdfWatch
): Promise<{ section: P2pSection; files: FilesKey }> => {
  const id = b64u(randomBytes(16))
  const salt = randomBytes(SALT_BYTES)
  const { section, files } = await sealWith(
    await dumpBytes(db, now, { id }),
    pass,
    kdf,
    salt,
    watch
  )
  return { section, files: { id, salt: b64u(salt), key: files as CryptoKey } }
}

export const unlockP2p = async (
  sec: P2pSection,
  pass: string,
  lim: TransferLimits = LOCAL,
  watch?: KdfWatch,
  backup?: BackupBinding
) => {
  const { plain } = await openWith(sec, pass, kdfBounds(lim.transfer), undefined, watch, backup)
  const dump = await parseDump(plain, lim)
  if (backup && keyId(dump.self.ik.pk) !== backup.ik) throw new TransferError(DAMAGED_DUMP)
  return dump
}

// The same, with the key for the files that follow it (from their header's salt).
export const unlockP2pWithFiles = async (
  sec: P2pSection,
  pass: string,
  head: FilesHead,
  lim: TransferLimits = LOCAL,
  watch?: KdfWatch
): Promise<{ dump: Dump; files: FilesKey }> => {
  const salt = bytesOf(head.salt, SALT_BYTES)
  if (!salt) throw new TransferError(DAMAGED_DUMP)
  const { plain, files } = await openWith(sec, pass, kdfBounds(lim.transfer), salt, watch)
  const dump = await parseDump(plain, lim)
  if (dump.id !== head.id) throw new TransferError(DAMAGED_DUMP)
  return { dump, files: { id: head.id, salt: head.salt, key: files as CryptoKey } }
}

// ----- Import -----

// No identity here yet; this identity (merge); or another one (replace, after a warning).
export type ImportKind = 'new' | 'merge' | 'replace'

export const importKind = (local: SelfRecord | undefined, dump: Dump): ImportKind =>
  !local ? 'new' : equalBytes(local.ik.pk, dump.self.ik.pk) ? 'merge' : 'replace'

// This identity already took this file in: importing it again changes nothing.
export const alreadyImported = (local: SelfRecord | undefined, dump: Dump) =>
  !!local && importKind(local, dump) === 'merge' && (local.imports ?? []).includes(dump.id)

const withImport = (list: string[] | undefined, id: string, lim: TransferLimits) =>
  [...new Set([...(list ?? []).filter(x => x !== id), id])].slice(-lim.transfer.importsKept)

export interface Imported {
  kind: ImportKind
  contacts: number
  rooms: number
  events: number
  skipped: number
  // Files read from the `.rchat` file after the data.
  files?: FilesResult
}

// A new device key for the identity: the identity signs its cert and the revocation of the
// device the dump came from. The revocation time is now, or a little later if the old device
// signed events with a clock ahead of ours, so none of them falls after it.
export const moveSelf = (
  old: SelfRecord,
  at: number,
  label = 'Browser',
  importId?: string,
  lim: TransferLimits = LOCAL
): SelfRecord => {
  const dk = newKeyPair()
  const facts = {
    ik: keyId(old.ik.pk),
    dk: keyId(old.dk.pk),
    certs: old.certs,
    revocations: old.revocations,
  }
  const next = core().rotateMoveDevice(
    old.ik.sk,
    dk.pk,
    JSON.stringify(facts),
    at,
    label,
    lim.contacts.certsKept
  )
  if (!next) throw new TransferError(DAMAGED_DUMP)
  return {
    ...old,
    dk,
    ...answer<Pick<SelfRecord, 'cert' | 'certs' | 'revocations'>>(next),
    suffix: 0,
    moved: null,
    moving: null,
    exported: null,
    alert: null,
    imports: importId ? withImport(old.imports, importId, lim) : (old.imports ?? []),
  }
}

// A failed request aborts the transaction, and the import fails as a whole when it ends.
const fire = (p: Promise<unknown>) => void p.catch(() => {})

const asTx = (tx: LooseTx) => tx as unknown as InsertTx

// One `move` event per ten heads (events reference at most ten), signed by the new device.
const vouch = async (
  tx: LooseTx,
  self: SelfRecord,
  room: RoomRecord,
  now: number,
  lim: TransferLimits
) => {
  const author = { ik: self.ik, dk: self.dk }
  const me = keyId(self.ik.pk)
  const heads = room.heads
  let n = 0
  for (let i = 0; i < heads.length; i += EV.prev) {
    const part = heads.slice(i, i + EV.prev)
    const depth = Math.max(...part.map(h => h.depth)) + 1
    const { id, wire } = buildEvent(
      author,
      room.id,
      'move',
      {},
      part.map(h => h.id),
      depth,
      now
    )
    const res = await insertInto(asTx(tx), id, wire, now, {
      me,
      peer: room.peer,
      lim: lim.dag,
      own: true,
    })
    if (res.status !== 'new') continue
    await tx.objectStore('outbox').put({ id, room: room.id, created: now, deliveredTo: [] })
    n += 1
  }
  return n
}

const load = async (
  tx: LooseTx,
  names: string[],
  dump: Dump,
  now: number,
  label: string,
  lim: TransferLimits
): Promise<Imported> => {
  const meta = tx.objectStore('meta')
  // What belongs to this device stays: its device keys and what they sealed.
  const own: unknown[] = []
  for (const key of DEVICE_META) own.push(await meta.get(key))
  for (const n of names) fire(tx.objectStore(n).clear())
  DEVICE_META.forEach((key, i) => {
    if (own[i] !== undefined) fire(meta.put(own[i], key))
  })
  fire(meta.put(dbVersion(), 'schema'))
  const ik = keyId(dump.self.ik.pk)
  const oldDk = keyId(dump.self.dk.pk)
  // Events and bytes per room: DMs and servers are counted apart (purged server events count no
  // event; a server's ACL events are counted apart too).
  const perRoom = new Map<string, { n: number; acl: number; bytes: number }>()
  const count = (k: string, e: EventRecord) => {
    const u = perRoom.get(k) ?? { n: 0, acl: 0, bytes: 0 }
    const c = e.layer ? countOf(e) : { n: e.purged ? 0 : 1, acl: 0 }
    perRoom.set(k, { n: u.n + c.n, acl: u.acl + c.acl, bytes: u.bytes + storedSize(e.wire) })
  }
  let skipped = dump.skipped
  let latest = now
  const rooms: RoomRecord[] = []
  const oldTs = new Map<string, number>()
  let contacts = 0
  for (const [name, rows] of dump.stores) {
    if (!names.includes(name) || EXCLUDED.has(name) || name === 'self' || name === 'outbox')
      continue
    const st = tx.objectStore(name)
    const inline = st.keyPath !== null
    for (const r of rows) {
      let v = r.value
      if (!inline && r.key === undefined) {
        skipped += 1
        continue
      }
      if (name === 'events') {
        const e = v as EventRecord
        // A server event is checked and decided on the next start (server.ts load).
        if (e.layer) v = { ...e, imp: true }
        count(e.room, e)
        const ev = (e.wire as Wire).ev
        if (ev.sender === ik && ev.dev === oldDk) {
          latest = Math.max(latest, ev.ts)
          oldTs.set(e.id, ev.ts)
        }
      }
      // Dropped events' headers are checked on the next start too (server.ts load).
      if (name === 'dropped') v = { ...(v as object), imp: true }
      if (name === 'rooms') rooms.push(v as RoomRecord)
      if (name === 'contacts') contacts += 1
      fire(inline ? st.put(v) : st.put(v, r.key))
    }
  }
  const servers = new Set(rooms.filter(r => r.kind === 'server').map(r => r.id))
  // A server room's bytes counted the exporter's search rows: here they are the events', and the
  // index is built again on start (and counted then).
  for (const r of rooms)
    if (r.kind === 'server') {
      const u = perRoom.get(r.id) ?? { n: 0, acl: 0, bytes: 0 }
      fire(tx.objectStore('rooms').put({ ...r, count: u.n, acount: u.acl, bytes: u.bytes }))
    }
  const dms = { n: 0, acl: 0, bytes: 0 }
  const srv = { n: 0, acl: 0, bytes: 0 }
  for (const [room, u] of perRoom) {
    const t = servers.has(room) ? srv : dms
    t.n += u.n
    t.acl += u.acl
    t.bytes += u.bytes
  }
  fire(meta.put(dms.n, TOTAL))
  fire(meta.put(dms.bytes, TOTAL_BYTES))
  fire(meta.put(srv.n, SERVER_TOTAL))
  fire(meta.put(srv.acl, SERVER_ACL))
  fire(meta.put(srv.bytes, SERVER_TOTAL_BYTES))
  const revokedAt = Math.min(latest, now + EV.futureMs)
  // Events the old device dated after the revocation would be refused: they stay unsent.
  if (names.includes('outbox'))
    for (const r of rowsOf(dump, 'outbox')) {
      const o = r.value as OutboxRecord
      const late = (oldTs.get(o.id) ?? 0) > revokedAt
      fire(tx.objectStore('outbox').put(late ? { ...o, failed: true } : o))
    }
  const self = moveSelf(dump.self, revokedAt, label, dump.id, lim)
  await tx.objectStore('self').put(self)
  // Servers vouch differently: the new device posts its member event again on start.
  for (const room of rooms) if (room.kind !== 'server') await vouch(tx, self, room, now, lim)
  return { kind: 'new', contacts, rooms: rooms.length, events: dms.n + srv.n, skipped }
}

const merge = async (
  tx: LooseTx,
  names: string[],
  dump: Dump,
  local: SelfRecord,
  now: number,
  lim: TransferLimits
): Promise<Imported> => {
  const ik = keyId(local.ik.pk)
  const d = dump.self
  const revocations = mergeRevocations(local.revocations, d.revocations, ik, lim.contacts)
  const certs = mergeCerts(local.certs, [local.cert, ...d.certs], ik, revocations, lim.contacts)
  // The file may come from the device this one moved to: then this one is the old device.
  const gone = revocations.find(r => r.dk === keyId(local.dk.pk) && r.successor)
  const moved =
    local.moved ?? (gone ? { at: gone.revoked_at, successor: gone.successor as string } : null)
  const next: SelfRecord = {
    ...local,
    certs,
    revocations,
    profile: d.profile.updated > local.profile.updated ? d.profile : local.profile,
    moved,
    imports: withImport([...(local.imports ?? []), ...(d.imports ?? [])], dump.id, lim),
  }
  await tx.objectStore('self').put(moved ? withoutSecrets({ ...next, moving: null }) : next)

  let skipped = dump.skipped
  let contacts = 0
  const cs = tx.objectStore('contacts')
  for (const r of rowsOf(dump, 'contacts')) {
    const c = r.value as Contact
    const cur = (await cs.get(c.ik)) as Contact | undefined
    await cs.put(cur ? mergeContact(cur, c, now, lim.contacts) : c)
    contacts += 1
  }

  const roomStore = tx.objectStore('rooms')
  const before = new Map<string, RoomRecord | undefined>()
  const theirs = new Map<string, RoomRecord>()
  for (const r of rowsOf(dump, 'rooms')) {
    const room = r.value as RoomRecord
    const cur = (await roomStore.get(room.id)) as RoomRecord | undefined
    if (cur && cur.peer !== room.peer) {
      skipped += 1
      continue
    }
    before.set(room.id, cur)
    theirs.set(room.id, room)
    // A server room comes as it is: its events are admitted again when P2P starts. What we
    // set for ourselves there comes along, so this device writes the same room profile.
    if (!cur)
      await roomStore.put(
        room.kind === 'server'
          ? {
              ...blankRoom(room.id, '', room.created),
              kind: 'server',
              name: room.name,
              server: null,
              ...(room.profile ? { profile: room.profile } : {}),
            }
          : blankRoom(room.id, room.peer, room.created)
      )
    else if (room.kind === 'server' && room.profile && !cur.profile)
      await roomStore.put({ ...cur, profile: room.profile })
  }

  const evStore = tx.objectStore('events')
  const list = rowsOf(dump, 'events')
    .map(r => r.value)
    .filter((v): v is EventRecord => {
      const ok = theirs.has((v as EventRecord).room)
      if (!ok) skipped += 1
      return ok
    })
    .sort((a, b) => a.depth - b.depth)
  let events = 0
  for (const e of list) {
    if (await evStore.get(e.id)) continue
    const room = theirs.get(e.room) as RoomRecord
    if (room.kind === 'server') {
      await putServerRow(tx, e)
      events += 1
      continue
    }
    const res = await insertInto(asTx(tx), e.id, e.wire, e.receivedAt, {
      me: ik,
      peer: room.peer,
      lim: lim.dag,
    })
    if (res.status === 'new') events += 1
    else if (res.status !== 'dup') skipped += 1
  }

  const box = tx.objectStore('outbox')
  for (const r of rowsOf(dump, 'outbox')) {
    const o = r.value as OutboxRecord
    if (!(await evStore.get(o.id))) continue
    const cur = (await box.get(o.id)) as OutboxRecord | undefined
    await box.put(
      cur
        ? {
            ...cur,
            deliveredTo: [...new Set([...cur.deliveredTo, ...o.deliveredTo])],
            failed: !!cur.failed && !!o.failed,
          }
        : o
    )
  }

  // Imported events count as read where either copy had read them.
  for (const [id, prev] of before) {
    const cur = (await roomStore.get(id)) as RoomRecord
    const other = theirs.get(id) as RoomRecord
    const unread = Math.min(cur.unread, (prev?.unread ?? 0) + other.unread)
    const pings = Math.min(cur.pings, (prev?.pings ?? 0) + other.pings)
    await roomStore.put({
      ...cur,
      unread,
      pings,
      readSeq: Math.max(cur.readSeq, cur.lastSeq - unread),
    })
  }

  const handled = new Set(['self', 'contacts', 'rooms', 'events', 'children', 'outbox'])
  for (const [name, rows] of dump.stores) {
    if (!names.includes(name) || EXCLUDED.has(name) || handled.has(name)) continue
    const st = tx.objectStore(name)
    const inline = st.keyPath !== null
    for (const r of rows) {
      if (!inline && r.key === undefined) continue
      const key = inline ? keyOf(r.value, st.keyPath as string | string[]) : r.key
      if (key === undefined) continue
      const v = name === 'dropped' ? { ...(r.value as object), imp: true } : r.value
      const have = await st.get(key)
      if (have === undefined || (name === 'letters_objects' && newerProfileObject(have, v, ik)))
        await (inline ? st.put(v) : st.put(v, r.key))
    }
  }
  return { kind: 'merge', contacts, rooms: theirs.size, events, skipped }
}

const keyOf = (v: unknown, path: string | string[]): IDBValidKey | undefined => {
  if (!isRecord(v)) return undefined
  if (Array.isArray(path)) {
    const parts = path.map(p => v[p])
    return parts.every(p => p !== undefined) ? (parts as IDBValidKey[]) : undefined
  }
  return v[path] as IDBValidKey | undefined
}

// Writes the dump in one transaction; any error aborts it, so the database is as before.
export const applyImport = async (
  db: P2pDatabase,
  dump: Dump,
  kind: ImportKind,
  opts: {
    now?: number
    label?: string
    destinationKey?: string | null
    lim?: TransferLimits
    signal?: AbortSignal
    check?: () => void
  } = {}
): Promise<Imported> => {
  const now = opts.now ?? time().now()
  const lim = opts.lim ?? LOCAL
  const names = storeNames(db)
  const checkDestination = (local: SelfRecord | undefined) => {
    if (
      opts.destinationKey !== undefined &&
      (local ? keyId(local.ik.pk) : null) !== opts.destinationKey
    )
      throw new TransferError(CHANGED)
    if (importKind(local, dump) !== kind) throw new TransferError(CHANGED)
  }
  if (rowsOf(dump, 'letters_objects').some(row => hasPostImage(row.value))) {
    // Creating a device key needs a transaction of its own. Check the target
    // before doing so, then check again when the import transaction begins.
    checkDestination(await db.get('self', 'me'))
    if (opts.signal?.aborted) throw new Cancelled()
    opts.check?.()
    await sealImages(sealingOf(db), keyId(dump.self.ik.pk))
  }
  const tx = db.transaction(names as StoreName[], 'readwrite') as unknown as LooseTx
  tx.done.catch(() => {})
  const abort = () => {
    try {
      tx.abort()
    } catch {
      // Already finished.
    }
  }
  opts.signal?.addEventListener('abort', abort)
  try {
    if (opts.signal?.aborted) throw new Cancelled()
    opts.check?.()
    const local = (await tx.objectStore('self').get('me')) as SelfRecord | undefined
    checkDestination(local)
    if (alreadyImported(local, dump)) {
      await tx.done
      return { kind: 'merge', contacts: 0, rooms: 0, events: 0, skipped: 0 }
    }
    const res =
      kind === 'merge'
        ? await merge(tx, names, dump, local as SelfRecord, now, lim)
        : {
            ...(await load(tx, names, dump, now, opts.label ?? 'Browser', lim)),
            kind,
          }
    // The search index is built again from the events now stored (server.ts start).
    opts.check?.()
    await tx.objectStore('meta').put(SEARCH_STALE, SEARCH_META)
    opts.check?.()
    await tx.done
    return res
  } catch (e) {
    abort()
    if (opts.signal?.aborted) throw new Cancelled()
    throw e
  } finally {
    opts.signal?.removeEventListener('abort', abort)
  }
}

// ----- Files in the `.rchat` file -----
//
// With "Include downloaded attachments", the `.rchat` file is the config text line, then
// FILES_MAGIC, a header line `{v, id, salt}` (`id` is the dump's, so files can't be moved to
// another export), then frames: u32 (big endian; top bit set on the last frame) length, then
// AES-256-GCM ciphertext under a key from the passphrase key (HKDF, the header's salt), with the
// frame counter as nonce and `FILES_AAD || id || u64 counter || last` as associated data, so
// frames can't be reordered, dropped or spliced, and a cut is noticed. Plaintext: one kind byte,
// then a file's header (JSON), one 1 MiB block of it, a drop of the current file, or the end.
// Both sides go one block at a time, so a file of any size fits; the string and QR forms never
// carry files.

export const FILES_MAGIC = 'RCHATFILES1\n'
const FILES_INFO = 'rchat-p2p files1'
// One block, its kind byte and the tag.
export const FILES_FRAME_MAX = BLOCK + 1 + 16

export const F_FILE = 1
export const F_BLOCK = 2
export const F_END = 3
const F_DROP = 4

export interface FilesKey {
  id: string
  salt: string
  key: CryptoKey
}

export interface FilesHead {
  id: string
  salt: string
}

export interface FilesResult {
  files: number
  skipped: number
  // The end frame arrived: nothing was cut off.
  complete: boolean
}

const frameParams = (frame: MoveFrameCore, id: string) => ({
  name: 'AES-GCM',
  iv: frame.nonce(),
  additionalData: frame.aad(id),
})

// One frame of the files part: its length word (with the last flag), then the sealed kind byte
// and body.
export const sealFilesFrame = async (
  fk: FilesKey,
  n: number,
  kind: number,
  body: Uint8Array,
  last = false
) => {
  const frame = core().moveFrame(BigInt(n), body.length, last)
  if (!frame) throw new TransferError(DAMAGED_DUMP)
  try {
    const pt = new Uint8Array(1 + body.length)
    pt[0] = kind
    pt.set(body, 1)
    const ct = await crypto.subtle.encrypt(frameParams(frame, fk.id), fk.key, pt)
    return concat(frame.header(), new Uint8Array(ct))
  } finally {
    frame.free()
  }
}

// Writes every complete file after the config text, one block in memory at a time. `write`
// gets the pieces in order (the caller streams them to disk or into a Blob).
export const writeFiles = async (
  db: P2pDatabase,
  fk: FilesKey,
  write: (part: Uint8Array) => Promise<void>,
  progress?: (done: number, total: number) => void
) => {
  const files = await exportFiles(db)
  const total = totalBytes(files)
  let done = 0
  let n = 0
  const frame = async (kind: number, body: Uint8Array, last = false) =>
    write(await sealFilesFrame(fk, n++, kind, body, last))
  const header = core().moveFilesHeader(fk.id, fk.salt)
  if (!header) throw new TransferError(DAMAGED_DUMP)
  await write(header)
  for (const { h } of files) {
    const rec = await db.get('blobs', h)
    if (!rec?.done) continue
    const meta = {
      h: rec.h,
      size: rec.size,
      own: rec.own,
      created: rec.created,
      lastUsed: rec.lastUsed,
    }
    await frame(F_FILE, utf8(JSON.stringify(meta)))
    const count = blockCount(rec.size)
    let ok = true
    for (let i = 0; i < count; i += 1) {
      const data = await readBlock(db, rec, i).catch(() => null)
      if (!data || data.length !== Math.min(BLOCK, rec.size - i * BLOCK)) {
        ok = false
        break
      }
      await frame(F_BLOCK, data)
      done += data.length
      progress?.(done, total)
    }
    if (!ok) await frame(F_DROP, new Uint8Array(0))
  }
  await frame(F_END, new Uint8Array(0), true)
}

// Reads exactly `n` bytes at a time from a stream, copying each byte once.
class ByteReader {
  private rest: Uint8Array = new Uint8Array(0)

  constructor(private reader: ReadableStreamDefaultReader<Uint8Array>) {}

  async read(n: number): Promise<Uint8Array | null> {
    const out = new Uint8Array(n)
    let at = 0
    while (at < n) {
      if (!this.rest.length) {
        const part = await this.reader.read()
        if (part.done) return null
        this.rest = part.value
      }
      const take = Math.min(this.rest.length, n - at)
      out.set(this.rest.subarray(0, take), at)
      at += take
      this.rest = this.rest.subarray(take)
    }
    return out
  }

  async header(max: number): Promise<FilesHead | null> {
    const magic = await this.read(FILES_MAGIC.length)
    if (!magic || new TextDecoder().decode(magic) !== FILES_MAGIC) return null
    // The bound includes the newline, both for a file preview and a paired stream.
    const line = new Uint8Array(max)
    for (let i = 0; i < line.length; i += 1) {
      const b = await this.read(1)
      if (!b) return null
      if (b[0] === 0x0a) {
        await coreReady()
        const parsed = core().parseMoveHeader(line.subarray(0, i))
        if (!parsed) return null
        const { id, salt } = answer<FilesHead>(parsed)
        return { id, salt }
      }
      line[i] = b[0]
    }
    return null
  }

  async frame(n: number, fk: FilesKey) {
    const head = await this.read(4)
    if (!head) return null
    const frame = core().parseMoveFrame(BigInt(n), head)
    if (!frame) return null
    try {
      const ct = await this.read(frame.size())
      if (!ct) return null
      const bytes = await crypto.subtle
        .decrypt(frameParams(frame, fk.id), fk.key, ct as BufferSource)
        .catch(() => null)
      if (!bytes) return null
      const plain = new Uint8Array(bytes)
      return { kind: plain[0], body: plain.subarray(1), last: frame.last() }
    } finally {
      frame.free()
    }
  }

  cancel() {
    void this.reader.cancel().catch(() => {})
  }
}

// The header of the files part of a `.rchat` file, or null when there is none.
export const filesHead = async (
  trailer: Blob,
  t: Pick<Tl, 'headMax'> = LOCAL.transfer
): Promise<FilesHead | null> => {
  if (trailer.size < FILES_MAGIC.length) return null
  const r = new ByteReader(
    trailer
      .slice(0, FILES_MAGIC.length + t.headMax)
      .stream()
      .getReader()
  )
  try {
    return await r.header(t.headMax)
  } finally {
    r.cancel()
  }
}

type FileMeta = Pick<BlobRecord, 'h' | 'size' | 'own' | 'created' | 'lastUsed'>
interface Incoming extends FileMeta {
  file: MoveFileCore
  type: string
  // A concurrent download or existing local copy owns its own blocks.
  had: boolean
}

// Reads the files part of a `.rchat` file into the database, one block at a time. Every block is
// checked against the hashes it adds up to and the file's root, and its type is sniffed here; a
// file that doesn't check out, or is cut off, is dropped (blocks and all). What came before a
// damaged or missing part stays.
// The files part as it arrives: a `.rchat` file's tail, or a stream from a paired device.
export type FilesSource = Blob | ReadableStream<Uint8Array>

export const importFiles = async (
  db: P2pDatabase,
  trailer: FilesSource,
  fk: FilesKey,
  progress?: (done: number) => void,
  t: Pick<Tl, 'headMax' | 'fileSizeMax'> = LOCAL.transfer
): Promise<FilesResult> => {
  const r = new ByteReader((trailer instanceof Blob ? trailer.stream() : trailer).getReader())
  const out: FilesResult = { files: 0, skipped: 0, complete: false }
  let cur: Incoming | null = null
  let n = 0
  let done = 0
  const finish = async (x: Incoming, hashes: Uint8Array) => {
    const tx = db.transaction(['blobs', 'blob_hashes'], 'readwrite')
    tx.done.catch(() => {})
    const now = await tx.objectStore('blobs').get(x.h)
    if (!now) {
      await tx.objectStore('blob_hashes').delete(partRange(x.h))
      for (const p of hashPages(x.h, hashes)) await tx.objectStore('blob_hashes').put(p)
      const rec: BlobRecord = {
        h: x.h,
        size: x.size,
        hashed: true,
        have: hashes.length / 32,
        done: true,
        type: x.type,
        own: x.own,
        wanted: false,
        created: x.created,
        lastUsed: x.lastUsed,
      }
      await tx.objectStore('blobs').put(rec)
    }
    await tx.done
    if (!now) out.files += 1
  }
  // Drop unverified bytes even when a stream, storage request or progress callback throws.
  const closeFile = async (x: Incoming, commit = false) => {
    let keep = false
    try {
      const hashes = commit && x.file.verified()
      if (hashes) {
        if (!x.had) await finish(x, hashes)
        keep = true
      }
    } finally {
      x.file.free()
      if (!keep) {
        out.skipped += 1
        if (!x.had) {
          const tx = db.transaction(['blobs', 'blob_parts'], 'readwrite')
          tx.done.catch(() => {})
          if (!(await tx.objectStore('blobs').get(x.h)))
            await tx.objectStore('blob_parts').delete(partRange(x.h))
          await tx.done
        }
      }
    }
  }
  try {
    const header = await r.header(t.headMax)
    if (!header || header.id !== fk.id || header.salt !== fk.salt) return out
    for (;;) {
      const frame = await r.frame(n++, fk)
      if (!frame) break
      const { kind, body, last } = frame
      if (kind === F_END) {
        out.complete = last && body.length === 0
        break
      }
      if (last) break
      if (kind === F_FILE || kind === F_DROP) {
        const prev = cur
        cur = null
        if (prev) await closeFile(prev)
        if (kind === F_DROP) continue
        const file = core().parseMoveFile(body, t.fileSizeMax)
        if (!file) {
          out.skipped += 1
          continue
        }
        const meta = answer<FileMeta>(file.meta())
        cur = { ...meta, file, type: NEUTRAL_TYPE, had: true }
        cur.had = !!(await db.get('blobs', meta.h))
      } else if (kind === F_BLOCK && cur) {
        const x: Incoming = cur
        const index = x.file.index()
        if (!x.file.append(body.length, await digest(body))) {
          cur = null
          await closeFile(x)
          continue
        }
        if (index === 0) x.type = safeType(body.subarray(0, SNIFF_BYTES))
        if (!x.had) {
          const part = await storedPart(db, x.h, index, body, await sealsFile(db, x.h))
          const tx = db.transaction(['blobs', 'blob_parts'], 'readwrite')
          tx.done.catch(() => {})
          x.had = !!(await tx.objectStore('blobs').get(x.h))
          if (!x.had) await tx.objectStore('blob_parts').put(part)
          await tx.done
        }
        done += body.length
        progress?.(done)
      } else {
        // Authenticated future frame or a block for an entry we skipped.
        continue
      }
      if (cur.file.complete()) {
        const x: Incoming = cur
        cur = null
        await closeFile(x, true)
      }
    }
  } finally {
    r.cancel()
    if (cur) await closeFile(cur)
  }
  return out
}
