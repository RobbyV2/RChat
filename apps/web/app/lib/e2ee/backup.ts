// The encryption key backup from the page: making and replacing its header with the backup
// phrase, approving this device with the phrase, restoring history from it and keeping it
// filled. The account key and the items keys stay in the worker; the page holds only what the
// phrase gives.
import { hkdfExpand } from '../crypto/kdf'
import { classical, signer, verify } from '../crypto/sig'
import { SUITE } from '../crypto/suite'
import type {
  BackupOut,
  BackupPut,
  Cert,
  Challenge,
  DeviceOut,
  E2eeMe,
  ItemIn,
  ItemOut,
  ItemsOut,
  ReAuthBody,
} from '../api/gen'
import { statusOf } from '../api_errors'
import { derive, phraseMessage } from '../backup_phrase'
import type { Page } from '../lists'
import { b64u, lp, unb64u } from './bytes'
import { aekBytes, backupPubsBytes } from './certs'
import type { Mls } from './mls_client'
import { isProfileKey, kemKeyText, kemPubOf, verifyProfile } from './profile'

export const MISMATCH =
  "This backup doesn't match your phrase. Don't trust this server's encryption state."
export const NO_BACKUP =
  "Your backup phrase can't approve devices until a device with encryption turns on backup. Approve from another device."
export const FULL = 'Your encrypted history backup is full'
export const NO_PHRASE = 'Without a backup phrase, your encrypted history is only on your devices.'
export const restoringText = (p: { done: number; total: number }) =>
  `Restoring encrypted history (${p.done} of ${p.total})`

// Most items one upload carries, and about the most bytes.
const UPLOAD_ITEMS = 100
const UPLOAD_BYTES = 4 * 1024 * 1024

export interface PhraseKeys {
  // The seed of the key the header is sealed to, and that key with its suite id.
  seed: Uint8Array
  pub: Uint8Array
  // The account recovery key (Ed25519 seed) and its public key, `users.recovery_pub`.
  recovery: Uint8Array
  recoveryPub: Uint8Array
}

// What the phrase gives: the phrase key, the sealing key of the seed HKDF-Expand(derive(seed,
// 'e2ee'), lp("rchat e2ee phrase kem v1"), 32), and the account recovery key.
export const phraseKeys = (seed: Uint8Array): PhraseKeys => {
  const kem = hkdfExpand('sha256', derive(seed, 'e2ee'), lp('rchat e2ee phrase kem v1'), 32)
  const recovery = derive(seed, 'account')
  return {
    seed: kem,
    pub: kemPubOf(kem),
    recovery,
    recoveryPub: recoverySigner(recovery, k => k.publicKey().subarray(1)),
  }
}

// The account recovery key of a phrase: a bare Ed25519 key, whose signatures are bare too.
const recoverySigner = <T>(recovery: Uint8Array, use: (k: ReturnType<typeof signer>) => T): T => {
  const key = signer(SUITE.c1, recovery)
  try {
    return use(key)
  } finally {
    key.free()
  }
}

const recoverySign = (recovery: Uint8Array, msg: Uint8Array) =>
  recoverySigner(recovery, k => k.sign(msg).subarray(1))

const recoveryVouched = (sig: string, msg: Uint8Array, key: Uint8Array) => {
  const s = unb64u(sig)
  return !!s && verify(classical(key), msg, classical(s)).ok
}

const verifies = (sig: string, msg: Uint8Array, key: Uint8Array) => {
  const s = unb64u(sig)
  return !!s && verifyProfile(key, msg, s)
}

// Whether a live header is sealed to a phrase key of the profile's suite. One of an older suite
// carries an account key no device holds any more: it reads as no backup, and the next backup
// replaces it.
export const currentHeader = (b: Pick<BackupOut, 'phrase_pub'>) => kemKeyText(b.phrase_pub)

const sameBytes = (a: Uint8Array, b: Uint8Array) =>
  a.length === b.length && a.every((x, i) => x === b[i])

// Whether header `b` of `username` is one this device may trust: sealed to the phrase's key,
// its phrase key signed by the account key the server lists, the account key vouched for by
// the phrase's recovery key, and not older than the newest header or key this device saw.
export const headerTrusted = (
  b: Pick<BackupOut, 'version' | 'phrase_pub' | 'pubs_sig' | 'aek_sig'>,
  o: {
    username: string
    keys: Pick<PhraseKeys, 'pub' | 'recoveryPub'>
    identityPub: string
    identitySeq: number
    marks: { backupVersion?: number; identitySeq?: number } | null
  }
) => {
  const aek = unb64u(o.identityPub)
  const phrase = unb64u(b.phrase_pub)
  if (!aek || !isProfileKey(aek) || !phrase || !sameBytes(phrase, o.keys.pub)) return false
  if (b.version < (o.marks?.backupVersion ?? 0) || o.identitySeq < (o.marks?.identitySeq ?? 0))
    return false
  return (
    verifies(b.pubs_sig, backupPubsBytes(o.username, b.version, phrase), aek) &&
    recoveryVouched(b.aek_sig, aekBytes(o.username, aek, o.identitySeq), o.keys.recoveryPub)
  )
}

export interface BackupApi {
  me(): Promise<E2eeMe>
  // The live header; null when there is none.
  get(): Promise<BackupOut | null>
  put(body: BackupPut): Promise<BackupOut>
  items(cursor: string | null): Promise<Page<ItemOut>>
  putItems(items: ItemIn[]): Promise<ItemsOut>
  challenge(username: string): Promise<Challenge>
  approve(id: string, body: { cert: Cert; reauth: ReAuthBody }): Promise<DeviceOut>
}

type BackupCalls = Pick<
  Mls,
  | 'backup'
  | 'sealBackup'
  | 'openHeader'
  | 'keepBackup'
  | 'dropBackup'
  | 'backupItems'
  | 'backupDone'
  | 'restoreItems'
  | 'certifySelf'
  | 'keepIdentity'
  | 'dropIdentity'
  | 'device'
  | 'marks'
>

export interface BackupDeps {
  ds: BackupApi
  mls: BackupCalls
  username: string
  // Server-comparable milliseconds; and a wait the caller's scheduler ends.
  now(): number
  wait(ms: number): Promise<void>
}

// A confirmation comes at most every 3 seconds per session.
const PACE_MS = 3_500
const PACE_TRIES = 3

// `send`, again after the pause the server asks for between confirmations.
const paced = async <T>(d: BackupDeps, send: () => Promise<T>): Promise<T> => {
  for (let attempt = 1; ; attempt++) {
    try {
      return await send()
    } catch (e) {
      if (statusOf(e) !== 429 || attempt >= PACE_TRIES) throw e
      await d.wait(PACE_MS)
    }
  }
}

// A backup phrase proof of `purpose` about `context`, signed with the phrase's recovery key.
const proof = async (
  d: BackupDeps,
  recovery: Uint8Array,
  purpose: string,
  context: string
): Promise<ReAuthBody> => {
  const { nonce, username } = await d.ds.challenge(d.username)
  const sig = recoverySign(recovery, phraseMessage(purpose, username, nonce, context))
  return { phrase: { nonce, sig: b64u(sig) } }
}

const CHANGED_TRIES = 2

// Makes the account's key backup, or replaces its header, sealed to the phrase of `seed`: a new
// items key, the account key vouched for by the phrase. Used when backup is first turned on,
// after the phrase is set or reset, and after the account key changed.
export async function makeBackup(d: BackupDeps, seed: Uint8Array): Promise<void> {
  const keys = phraseKeys(seed)
  const phrasePub = b64u(keys.pub)
  for (let attempt = 0; ; attempt++) {
    const me = await d.ds.me()
    if (!me.account) throw new Error('Set up encryption on this device first')
    const live = await d.ds.get()
    const version = (me.backup?.version ?? 0) + 1
    const aek = unb64u(me.account.identity_pub)
    if (!aek) throw new Error('This account has no key')
    const aekSig = b64u(
      recoverySign(keys.recovery, aekBytes(d.username, aek, me.account.identity_seq))
    )
    const sealed = await d.mls.sealBackup(d.username, version, phrasePub)
    try {
      await paced(d, async () => {
        const reauth =
          live?.phrase_pub === phrasePub
            ? undefined
            : await proof(d, keys.recovery, 'set_e2ee_backup', phrasePub)
        return d.ds.put({ version, phrase_pub: phrasePub, aek_sig: aekSig, ...sealed, reauth })
      })
    } catch (e) {
      await d.mls.dropBackup()
      if (statusOf(e) === 409 && attempt < CHANGED_TRIES) continue
      throw e
    }
    await d.mls.keepBackup(version, phrasePub)
    return
  }
}

// Replaces the header without the phrase, sealed to the key the live one is sealed to, with a
// new items key: after an approved device is revoked, items written from now on are out of its
// reach. Only when this device checks the live header's phrase key under the account key it
// holds; `none` without a live header.
export async function resealBackup(
  d: BackupDeps,
  account: { identityPub: string }
): Promise<'resealed' | 'none' | 'mismatch'> {
  const live = await d.ds.get()
  if (!live || !currentHeader(live)) return 'none'
  const marks = await d.mls.marks()
  const aek = unb64u(account.identityPub)
  const phrase = unb64u(live.phrase_pub)
  if (!aek || !isProfileKey(aek) || !phrase) return 'mismatch'
  if (live.version < (marks?.backupVersion ?? 0)) return 'mismatch'
  if (marks?.phrasePub && marks.phrasePub !== live.phrase_pub) return 'mismatch'
  if (!verifies(live.pubs_sig, backupPubsBytes(d.username, live.version, phrase), aek))
    return 'mismatch'
  const version = live.version + 1
  const sealed = await d.mls.sealBackup(d.username, version, live.phrase_pub)
  try {
    await d.ds.put({ version, phrase_pub: live.phrase_pub, aek_sig: live.aek_sig, ...sealed })
  } catch (e) {
    await d.mls.dropBackup()
    throw e
  }
  await d.mls.keepBackup(version, live.phrase_pub)
  return 'resealed'
}

export type PhraseApproval = 'approved' | 'no_backup' | 'mismatch'

// Approves this pending device with the backup phrase: opens the live header with the phrase,
// checks it against the account key the server lists, certifies this device with the account
// key it holds and proves the phrase for this device's key.
export async function approveByPhrase(d: BackupDeps, seed: Uint8Array): Promise<PhraseApproval> {
  const keys = phraseKeys(seed)
  const live = await d.ds.get()
  if (!live || !currentHeader(live)) return 'no_backup'
  const me = await d.ds.me()
  const dev = await d.mls.device()
  if (!me.account || !dev || me.device?.id !== dev.id) return 'mismatch'
  const marks = await d.mls.marks()
  const trusted = headerTrusted(live, {
    username: d.username,
    keys,
    identityPub: me.account.identity_pub,
    identitySeq: me.account.identity_seq,
    marks,
  })
  if (!trusted) return 'mismatch'
  const opened = await d.mls.openHeader(d.username, live.version, b64u(keys.seed), live.header)
  if (
    !opened ||
    opened.identityPub !== me.account.identity_pub ||
    opened.identitySeq !== me.account.identity_seq
  ) {
    await d.mls.dropIdentity()
    await d.mls.dropBackup()
    return 'mismatch'
  }
  try {
    const cert = await d.mls.certifySelf(Math.floor(d.now() / 1000), opened.identitySeq)
    await paced(d, async () =>
      d.ds.approve(dev.id, {
        cert,
        reauth: await proof(d, keys.recovery, 'approve_device', `${dev.id}:${dev.signaturePub}`),
      })
    )
  } catch (e) {
    await d.mls.dropIdentity()
    await d.mls.dropBackup()
    throw e
  }
  await d.mls.keepIdentity(opened.identitySeq)
  await d.mls.keepBackup(live.version, live.phrase_pub)
  return 'approved'
}

// Every item of the backup, page by page.
const allItems = async (d: BackupDeps) => {
  const out: ItemOut[] = []
  let cursor: string | null = null
  do {
    const page = await d.ds.items(cursor)
    out.push(...page.items)
    cursor = page.next
  } while (cursor)
  return out
}

// Fills this device's epochs and trust from the backup, item by item, with how far it got.
// Items that don't open are passed over.
export async function* restore(
  d: BackupDeps,
  only?: (item: ItemOut) => boolean
): AsyncGenerator<{ done: number; total: number; epochs: number; failed: number }> {
  if (!(await d.mls.backup())) return
  const items = (await allItems(d)).filter(it => !only || only(it))
  let epochs = 0
  let failed = 0
  for (let i = 0; i < items.length; i++) {
    const got = await d.mls.restoreItems(d.username, [items[i]])
    epochs += got.epochs
    failed += got.failed
    yield { done: i + 1, total: items.length, epochs, failed }
  }
}

// Fills the epochs of group `gid` this device missed from the backup; how many it kept.
export async function fillGap(d: BackupDeps, gid: string): Promise<number> {
  let epochs = 0
  for await (const p of restore(d, it => it.kind === 'epochs' && it.item.startsWith(`${gid}:`)))
    epochs = p.epochs
  return epochs
}

export type Upload = 'done' | 'none' | 'full' | 'stale'

// Backs up what this device kept since its last upload. `stale` when another device replaced
// the header since and this one doesn't hold its items key; `full` at the account's limit.
export async function uploadEpochs(d: BackupDeps): Promise<Upload> {
  const ready = await d.mls.backupItems(d.username)
  if (!ready) return 'none'
  const batches: ItemIn[][] = [[]]
  let size = 0
  for (const it of ready.items) {
    const last = batches[batches.length - 1]
    if (last.length >= UPLOAD_ITEMS || (last.length && size + it.data.length > UPLOAD_BYTES)) {
      batches.push([])
      size = 0
    }
    batches[batches.length - 1].push(it)
    size += it.data.length
  }
  try {
    for (const b of batches) if (b.length) await d.ds.putItems(b)
  } catch (e) {
    const s = statusOf(e)
    if (s === 413) return 'full'
    if (s === 400 || s === 404) return 'stale'
    throw e
  }
  await d.mls.backupDone(ready.upto)
  return 'done'
}
