// What a device keeps for end-to-end encryption, in one IndexedDB database per account: its
// device keys, its MLS groups and each epoch's exports. Every secret is sealed with AES-GCM
// under a non-extractable key of this browser profile (or, on a shared computer, under a key
// that also needs the session's share), and every write asks for strict durability, so a power
// loss never hands back a state older than one the device already used.
import { deleteDB, openDB, type IDBPDatabase } from 'idb'
import { cat, lp, u64, utf8 } from './bytes'
import type { Ratchet } from './windows'

export const DB_PREFIX = 'rchat_e2ee:'
const VERSION = 3
const STRICT = { durability: 'strict' } as const

// A secret as stored: AES-GCM under the device's local key, bound to what it is.
export interface Sealed {
  iv: Uint8Array
  ct: Uint8Array
}

export interface EpochExport {
  epoch: number
  content: Uint8Array
  ephemeral: Uint8Array
  call: Uint8Array
  // When the epoch started and ended, in server seconds; null while it is the current one.
  start: number
  end: number | null
}

export interface LeafInterval {
  leaf: number
  device: string
  signaturePub: string
  from: number
  to: number | null
}

// What the page keeps track of for a group: the last handshake read, when the epoch started
// and when this device last committed (server seconds).
export interface GroupMeta {
  gid: string
  epoch: number
  after: number
  at: number
  ownAt: number | null
}

export interface GroupRecord extends GroupMeta {
  blob: Uint8Array
  exports: EpochExport[]
  // The new epoch's window keys of disappearing messages; kept apart from the exports.
  windows?: Ratchet[]
  leafMap: LeafInterval[]
  seen: { epoch: number; highestId: number; end: number | null }[]
}

// The device as stored. Its secrets are sealed.
export interface DeviceRow {
  v: 1
  id: string
  username: string
  signaturePub: string
  historyPub: string
  shared: boolean
  secret: Sealed
  history: Sealed
  packages: Sealed
}

interface StoredGroup extends GroupMeta {
  blob: Sealed
  leafMap: LeafInterval[]
  seen: GroupRecord['seen']
}

interface StoredWindow extends Omit<Ratchet, 'key'> {
  key: Sealed
}

interface StoredExport {
  gid: string
  epoch: number
  content: Sealed
  ephemeral: Sealed
  call: Sealed
  start: number
  end: number | null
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

const bound = (what: string, ...parts: Uint8Array[]) => cat(lp(what), ...parts)

export const seal = async (key: CryptoKey, aad: Uint8Array, plain: Uint8Array): Promise<Sealed> => {
  const iv = crypto.getRandomValues(new Uint8Array(12))
  const ct = new Uint8Array(
    await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: buf(iv), additionalData: buf(aad) },
      key,
      buf(plain)
    )
  )
  return { iv, ct }
}

export const unseal = async (key: CryptoKey, aad: Uint8Array, s: Sealed): Promise<Uint8Array> =>
  new Uint8Array(
    await crypto.subtle.decrypt(
      { name: 'AES-GCM', iv: buf(s.iv), additionalData: buf(aad) },
      key,
      buf(s.ct)
    )
  )

const deviceAad = (field: string, id: string) => bound(`rchat device ${field}`, utf8(id))
const groupAad = (field: string, gid: string, epoch: number) =>
  bound(`rchat group ${field}`, utf8(gid), u64(epoch))

export interface DeviceSecrets {
  secret: Uint8Array
  history: Uint8Array
  packages: Uint8Array
}

export const sealDevice = async (
  key: CryptoKey,
  info: Omit<DeviceRow, 'v' | 'secret' | 'history' | 'packages'>,
  s: DeviceSecrets
): Promise<DeviceRow> => ({
  v: 1,
  ...info,
  secret: await seal(key, deviceAad('secret', info.id), s.secret),
  history: await seal(key, deviceAad('history', info.id), s.history),
  packages: await seal(key, deviceAad('packages', info.id), s.packages),
})

export const openDevice = async (key: CryptoKey, row: DeviceRow): Promise<DeviceSecrets> => ({
  secret: await unseal(key, deviceAad('secret', row.id), row.secret),
  history: await unseal(key, deviceAad('history', row.id), row.history),
  packages: await unseal(key, deviceAad('packages', row.id), row.packages),
})

export const readDevice = async (db: E2eeDb): Promise<DeviceRow | null> => {
  const row = (await tx(db, ['meta'], 'readonly').objectStore('meta').get('device')) as
    DeviceRow | undefined
  return row?.v === 1 ? row : null
}

export const writeDevice = async (db: E2eeDb, row: DeviceRow) => {
  const t = tx(db, ['meta'], 'readwrite')
  await t.objectStore('meta').put(row, 'device')
  await t.done
}

const sealExport = async (key: CryptoKey, gid: string, e: EpochExport): Promise<StoredExport> => ({
  gid,
  epoch: e.epoch,
  content: await seal(key, groupAad('content', gid, e.epoch), e.content),
  ephemeral: await seal(key, groupAad('ephemeral', gid, e.epoch), e.ephemeral),
  call: await seal(key, groupAad('call', gid, e.epoch), e.call),
  start: e.start,
  end: e.end,
})

const windowAad = (r: Pick<Ratchet, 'gid' | 'epoch' | 'timer' | 'window'>) =>
  bound('rchat group window', utf8(r.gid), u64(r.epoch), u64(r.timer), u64(r.window))

const sealWindow = async (key: CryptoKey, r: Ratchet): Promise<StoredWindow> => ({
  ...r,
  key: await seal(key, windowAad(r), r.key),
})

const windowRange = (gid: string) =>
  IDBKeyRange.bound([gid, 0, 0], [gid, Number.MAX_SAFE_INTEGER, Number.MAX_SAFE_INTEGER])

// Every window key kept for a group; the ones that don't open are left out.
export const readWindows = async (db: E2eeDb, key: CryptoKey, gid: string): Promise<Ratchet[]> => {
  const rows = (await tx(db, ['windows'], 'readonly')
    .objectStore('windows')
    .getAll(windowRange(gid))) as StoredWindow[]
  const out = await Promise.all(
    rows.map(async (r): Promise<Ratchet | null> => {
      try {
        return { ...r, key: await unseal(key, windowAad(r), r.key) }
      } catch {
        return null
      }
    })
  )
  return out.filter((r): r is Ratchet => r !== null)
}

// The groups that keep window keys.
export const windowGroups = async (db: E2eeDb): Promise<string[]> => {
  const keys = (await tx(db, ['windows'], 'readonly').objectStore('windows').getAllKeys()) as [
    string,
    number,
    number,
  ][]
  return [...new Set(keys.map(k => k[0]))]
}

// Keeps the window keys `put` and deletes the ones `gone` names, in one transaction.
export const writeWindows = async (
  db: E2eeDb,
  key: CryptoKey,
  put: readonly Ratchet[],
  gone: readonly Pick<Ratchet, 'gid' | 'epoch' | 'timer'>[]
) => {
  const sealed = await Promise.all(put.map(r => sealWindow(key, r)))
  const t = tx(db, ['windows'], 'readwrite')
  const store = t.objectStore('windows')
  await Promise.all([
    ...sealed.map(r => store.put(r)),
    ...gone.map(r => store.delete([r.gid, r.epoch, r.timer])),
  ])
  await t.done
}

// Writes a merge: the group's blob at its new epoch, the exports it brings (the new epoch's,
// and the previous one with its end, or `closing` to end an epoch already kept) and the leaf
// map's changes, in one transaction. A failure leaves the previous epoch's record whole.
export const writeMerge = async (
  db: E2eeDb,
  key: CryptoKey,
  rec: GroupRecord,
  closing?: { epoch: number; end: number }
) => {
  const group: StoredGroup = {
    gid: rec.gid,
    epoch: rec.epoch,
    after: rec.after,
    at: rec.at,
    ownAt: rec.ownAt,
    blob: await seal(key, groupAad('blob', rec.gid, rec.epoch), rec.blob),
    leafMap: rec.leafMap,
    seen: rec.seen,
  }
  const exports = await Promise.all(rec.exports.map(e => sealExport(key, rec.gid, e)))
  const windows = await Promise.all((rec.windows ?? []).map(r => sealWindow(key, r)))
  // An ended epoch keeps no call root.
  const noCall =
    closing && (await seal(key, groupAad('call', rec.gid, closing.epoch), new Uint8Array()))
  const t = tx(db, ['groups', 'exports', 'windows'], 'readwrite')
  const ending = async () => {
    if (!closing || !noCall) return
    const store = t.objectStore('exports')
    const kept = (await store.get([rec.gid, closing.epoch])) as StoredExport | undefined
    if (kept) await store.put({ ...kept, end: kept.end ?? closing.end, call: noCall })
    const ratchets = t.objectStore('windows')
    const open = (await ratchets.getAll(
      IDBKeyRange.bound(
        [rec.gid, closing.epoch, 0],
        [rec.gid, closing.epoch, Number.MAX_SAFE_INTEGER]
      )
    )) as StoredWindow[]
    await Promise.all(
      open.filter(r => r.end === null).map(r => ratchets.put({ ...r, end: closing.end }))
    )
  }
  try {
    await Promise.all([
      t.objectStore('groups').put(group),
      ...exports.map(e => t.objectStore('exports').put(e)),
      ...windows.map(r => t.objectStore('windows').put(r)),
      ending(),
    ])
  } catch (e) {
    void t.done.catch(() => {})
    try {
      t.abort()
    } catch {
      // A transaction that already ended has nothing left to undo.
    }
    throw e
  }
  await t.done
}

// A group with every export kept for it, oldest first; null when there is none or it doesn't
// open.
export const readGroup = async (
  db: E2eeDb,
  key: CryptoKey,
  gid: string
): Promise<GroupRecord | null> => {
  const t = tx(db, ['groups', 'exports'], 'readonly')
  const group = (await t.objectStore('groups').get(gid)) as StoredGroup | undefined
  if (!group) return null
  const rows = (await t
    .objectStore('exports')
    .getAll(IDBKeyRange.bound([gid, 0], [gid, Number.MAX_SAFE_INTEGER]))) as StoredExport[]
  try {
    const exports = await Promise.all(
      rows.map(async (e): Promise<EpochExport> => ({
        epoch: e.epoch,
        content: await unseal(key, groupAad('content', gid, e.epoch), e.content),
        ephemeral: await unseal(key, groupAad('ephemeral', gid, e.epoch), e.ephemeral),
        call: await unseal(key, groupAad('call', gid, e.epoch), e.call),
        start: e.start,
        end: e.end,
      }))
    )
    return {
      gid,
      epoch: group.epoch,
      after: group.after ?? 0,
      at: group.at ?? 0,
      ownAt: group.ownAt ?? null,
      blob: await unseal(key, groupAad('blob', gid, group.epoch), group.blob),
      exports,
      leafMap: group.leafMap,
      seen: group.seen,
    }
  } catch {
    return null
  }
}

// Every export kept for a group, oldest first, whether or not the device holds the group now:
// epochs a backup or another device filled in open messages too. Empty when they don't open.
export const readExports = async (
  db: E2eeDb,
  key: CryptoKey,
  gid: string
): Promise<EpochExport[]> => {
  const rows = (await tx(db, ['exports'], 'readonly')
    .objectStore('exports')
    .getAll(IDBKeyRange.bound([gid, 0], [gid, Number.MAX_SAFE_INTEGER]))) as StoredExport[]
  try {
    return await Promise.all(
      rows.map(async (e): Promise<EpochExport> => ({
        epoch: e.epoch,
        content: await unseal(key, groupAad('content', gid, e.epoch), e.content),
        ephemeral: await unseal(key, groupAad('ephemeral', gid, e.epoch), e.ephemeral),
        call: await unseal(key, groupAad('call', gid, e.epoch), e.call),
        start: e.start,
        end: e.end,
      }))
    )
  } catch {
    return []
  }
}

// Keeps the epochs of `gid` this device doesn't have yet; the ones it has stay as they are.
// Answers how many it kept.
export const addExports = async (
  db: E2eeDb,
  key: CryptoKey,
  gid: string,
  exports: readonly EpochExport[]
) => {
  const sealed = await Promise.all(exports.map(e => sealExport(key, gid, e)))
  const t = tx(db, ['exports'], 'readwrite')
  const store = t.objectStore('exports')
  let added = 0
  for (const e of sealed) {
    if (await store.getKey([gid, e.epoch])) continue
    await store.put(e)
    added++
  }
  await t.done
  return added
}

// Writes `exports` of `gid` over the ones kept.
export const replaceExports = async (
  db: E2eeDb,
  key: CryptoKey,
  gid: string,
  exports: readonly EpochExport[]
) => {
  const sealed = await Promise.all(exports.map(e => sealExport(key, gid, e)))
  const t = tx(db, ['exports'], 'readwrite')
  await Promise.all(sealed.map(e => t.objectStore('exports').put(e)))
  await t.done
}

// Deletes the exports of epochs that ended before `at` (server seconds), with their window keys;
// answers how many epochs went. The current epoch of each group stays.
export const forgetBefore = async (db: E2eeDb, at: number) => {
  const t = tx(db, ['exports', 'windows'], 'readwrite')
  const gone: [string, number][] = []
  let cursor = await t.objectStore('exports').openCursor()
  while (cursor) {
    const e = cursor.value as StoredExport
    if (e.end !== null && e.end < at) {
      gone.push([e.gid, e.epoch])
      await cursor.delete()
    }
    cursor = await cursor.continue()
  }
  const windows = t.objectStore('windows')
  for (const [gid, epoch] of gone)
    await windows.delete(IDBKeyRange.bound([gid, epoch, 0], [gid, epoch, Number.MAX_SAFE_INTEGER]))
  await t.done
  return gone.length
}

// The groups that have exports, with or without a group record.
export const exportGroups = async (db: E2eeDb): Promise<string[]> => {
  const keys = (await tx(db, ['exports'], 'readonly').objectStore('exports').getAllKeys()) as [
    string,
    number,
  ][]
  return [...new Set(keys.map(k => k[0]))]
}

export const groupIds = async (db: E2eeDb): Promise<string[]> =>
  (await tx(db, ['groups'], 'readonly').objectStore('groups').getAllKeys()) as string[]

// Every group's page-side facts, without opening anything sealed.
export const groupMetas = async (db: E2eeDb): Promise<GroupMeta[]> => {
  const rows = (await tx(db, ['groups'], 'readonly')
    .objectStore('groups')
    .getAll()) as Partial<StoredGroup>[]
  return rows.flatMap(g =>
    typeof g.gid === 'string' && typeof g.epoch === 'number'
      ? [{ gid: g.gid, epoch: g.epoch, after: g.after ?? 0, at: g.at ?? 0, ownAt: g.ownAt ?? null }]
      : []
  )
}

// The group's leaf map and highest ids seen, kept as they are while its blob moves on.
export const groupFacts = async (db: E2eeDb, gid: string) => {
  const g = (await tx(db, ['groups'], 'readonly').objectStore('groups').get(gid)) as
    StoredGroup | undefined
  return g ? { meta: g as GroupMeta, leafMap: g.leafMap, seen: g.seen } : null
}

// Removes a group and every export and window key kept for it.
export const dropGroup = async (db: E2eeDb, gid: string) => {
  const t = tx(db, ['groups', 'exports', 'windows'], 'readwrite')
  await Promise.all([
    t.objectStore('groups').delete(gid),
    t.objectStore('exports').delete(IDBKeyRange.bound([gid, 0], [gid, Number.MAX_SAFE_INTEGER])),
    t.objectStore('windows').delete(windowRange(gid)),
  ])
  await t.done
}

// The account identity key (AEK) as this device holds it, its secret sealed.
export interface IdentityRow {
  v: 1
  pub: string
  seq: number
  sk: Sealed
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

// The account's key backup as this device holds it: the version of the newest header it knows,
// the key that header is sealed to, and every items key, sealed.
export interface BackupRow {
  v: 1
  version: number
  phrasePub: string
  keys: { version: number; key: Sealed }[]
}

// Up to where each group's epochs and the trust store were backed up from this device.
export interface UploadedRow {
  v: 1
  groups: Record<string, { sent: number; ended: number }>
  trust: string
}

// A pending device's request to be approved: the code an approving device must send back, shown
// in the device's QR beside a hash of the device's keys.
export interface AskRow {
  v: 1
  code: Sealed
}

const readMeta = async <T extends { v: 1 }>(db: E2eeDb, key: string): Promise<T | null> => {
  const row = (await tx(db, ['meta'], 'readonly').objectStore('meta').get(key)) as T | undefined
  return row?.v === 1 ? row : null
}

const writeMeta = async (db: E2eeDb, key: string, row: unknown) => {
  const t = tx(db, ['meta'], 'readwrite')
  if (row === null) await t.objectStore('meta').delete(key)
  else await t.objectStore('meta').put(row, key)
  await t.done
}

export const sealIdentity = async (
  key: CryptoKey,
  device: string,
  pub: string,
  seq: number,
  sk: Uint8Array
): Promise<IdentityRow> => ({ v: 1, pub, seq, sk: await seal(key, deviceAad('aek', device), sk) })

export const openIdentity = (key: CryptoKey, device: string, row: IdentityRow) =>
  unseal(key, deviceAad('aek', device), row.sk)

export const readIdentity = (db: E2eeDb) => readMeta<IdentityRow>(db, 'identity')
export const writeIdentity = (db: E2eeDb, row: IdentityRow | null) => writeMeta(db, 'identity', row)

export const readMarks = (db: E2eeDb) => readMeta<Marks>(db, 'marks')
export const writeMarks = (db: E2eeDb, row: Marks) => writeMeta(db, 'marks', row)

const itemsAad = (device: string, version: number) =>
  bound('rchat device items key', utf8(device), u64(version))

export const sealBackup = async (
  key: CryptoKey,
  device: string,
  version: number,
  phrasePub: string,
  keys: readonly { version: number; key: Uint8Array }[]
): Promise<BackupRow> => ({
  v: 1,
  version,
  phrasePub,
  keys: await Promise.all(
    keys.map(async k => ({
      version: k.version,
      key: await seal(key, itemsAad(device, k.version), k.key),
    }))
  ),
})

// The items keys, newest first.
export const openBackup = async (key: CryptoKey, device: string, row: BackupRow) =>
  (
    await Promise.all(
      row.keys.map(async k => ({
        version: k.version,
        key: await unseal(key, itemsAad(device, k.version), k.key),
      }))
    )
  ).sort((a, b) => b.version - a.version)

export const readBackup = (db: E2eeDb) => readMeta<BackupRow>(db, 'backup')
export const writeBackup = (db: E2eeDb, row: BackupRow | null) => writeMeta(db, 'backup', row)

export const readUploaded = (db: E2eeDb) => readMeta<UploadedRow>(db, 'uploaded')
export const writeUploaded = (db: E2eeDb, row: UploadedRow) => writeMeta(db, 'uploaded', row)

export const sealAsk = async (
  key: CryptoKey,
  device: string,
  code: Uint8Array
): Promise<AskRow> => ({
  v: 1,
  code: await seal(key, deviceAad('ask code', device), code),
})

export const openAsk = (key: CryptoKey, device: string, row: AskRow) =>
  unseal(key, deviceAad('ask code', device), row.code)

export const readAsk = (db: E2eeDb) => readMeta<AskRow>(db, 'approval code')
export const writeAsk = (db: E2eeDb, row: AskRow | null) => writeMeta(db, 'approval code', row)

// Drops what a device kept as itself, for the device that succeeds it in the same storage: its
// groups' MLS states, its account key, its backup keys and its approval request. The epochs
// it kept stay, so the content it read still opens.
export const forgetOwnState = async (db: E2eeDb) => {
  const t = tx(db, ['groups', 'meta'], 'readwrite')
  await Promise.all([
    t.objectStore('groups').clear(),
    ...['identity', 'backup', 'ask', 'approval code'].map(k => t.objectStore('meta').delete(k)),
  ])
  await t.done
}

// What this device trusts about other accounts, one record per username.
export const readTrust = async (db: E2eeDb): Promise<unknown[]> =>
  tx(db, ['trust'], 'readonly').objectStore('trust').getAll()

export const writeTrust = async (db: E2eeDb, rows: readonly { username: string }[]) => {
  const t = tx(db, ['trust'], 'readwrite')
  for (const r of rows) await t.objectStore('trust').put(r)
  await t.done
}
