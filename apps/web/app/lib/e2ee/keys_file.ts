// Encryption keys files: what this device keeps to read encrypted history, sealed under a
// passphrase and saved through the platform, then opened again here or on another approved
// device. The passphrase key and the file's shape are the ones the P2P move file uses (Argon2id,
// then AES-256-GCM); the secrets themselves are sealed and opened in the worker.
import { b64u, fromB64u, randomBytes } from '../p2p/canonical'
import { cleanP2pSection, IV_BYTES, SALT_BYTES, type Kdf, type P2pSection } from '../p2p/section'
import {
  checkKdf,
  passAad,
  passKey,
  TransferError,
  WRONG_PASS,
  type KdfBounds,
  type KdfWatch,
} from '../p2p/transfer'
import { jsonObject, parseJson } from '../schema'
import type { KeysImported } from './keys_payload'
import type { Mls } from './mls_client'

export type { KeysImported } from './keys_payload'

export const KEYS_EXT = '.rchatkeys'
export const KEYS_ACCEPT = `${KEYS_EXT},application/json`
export const KEYS_FILE_MAX = 64 * 1024 * 1024
const TAG = 'rchat-e2ee-keys1\0'

export const NOT_KEYS = 'This isn’t an encryption keys file'
export const OTHER_ACCOUNT = 'This keys file is for another account'
export const DAMAGED_KEYS = 'This keys file is damaged'

export interface KeysDeps {
  mls: Pick<Mls, 'sealKeys' | 'openKeys'>
  kdf: Kdf
  bounds: KdfBounds
  watch?: KdfWatch
  random?: (n: number) => Uint8Array
}

// What a keys file binds besides its sealed text.
export const keysAad = (kdf: Kdf, salt: string) => passAad(TAG, kdf, salt)

export const keysFileName = (username: string, at: number) =>
  `${username}-encryption-keys-${new Date(at).toISOString().slice(0, 10)}${KEYS_EXT}`

// This device's keys sealed under `password`; the account's key only with `includeAccountKey`.
export async function exportKeys(
  deps: KeysDeps,
  password: string,
  includeAccountKey: boolean
): Promise<Blob> {
  const random = deps.random ?? randomBytes
  const kdf = deps.kdf
  const salt = random(SALT_BYTES)
  const iv = random(IV_BYTES)
  const saltText = b64u(salt)
  const key = await passKey(password, salt, kdf, deps.watch)
  const ct = await deps.mls.sealKeys(key, iv, keysAad(kdf, saltText), includeAccountKey)
  const file: P2pSection = { v: 1, kdf: { ...kdf }, salt: saltText, iv: b64u(iv), ct: b64u(ct) }
  return new Blob([JSON.stringify(file)], { type: 'application/json' })
}

// The file's sealed form, or null when the text isn't one.
export const readKeysFile = (text: string): P2pSection | null => {
  const raw = parseJson(text, jsonObject)
  return raw.ok ? (cleanP2pSection(raw.value) ?? null) : null
}

// Merges the keys file `text` into this device. It never replaces the account's key with one
// that isn't `account`'s current key, and never lowers what this device has seen.
export async function importKeys(
  deps: KeysDeps,
  text: string,
  password: string,
  account: { identityPub: string | null; identitySeq: number }
): Promise<KeysImported> {
  const file = readKeysFile(text)
  if (!file) throw new TransferError(NOT_KEYS)
  checkKdf(file.kdf, deps.bounds)
  const key = await passKey(password, fromB64u(file.salt), file.kdf, deps.watch)
  const out = await deps.mls.openKeys(
    key,
    fromB64u(file.iv),
    keysAad(file.kdf, file.salt),
    fromB64u(file.ct),
    account
  )
  if (out === 'wrong') throw new TransferError(WRONG_PASS)
  if (out === 'damaged') throw new TransferError(DAMAGED_KEYS)
  if (out === 'other_account') throw new TransferError(OTHER_ACCOUNT)
  return out
}

export const importedText = (r: KeysImported) =>
  [
    r.epochs === 0
      ? 'This device already had every key in the file.'
      : `Added ${r.epochs} ${r.epochs === 1 ? 'key' : 'keys'}. Earlier messages can be read here.`,
    ...(r.identity === 'imported' ? ['Your account key was added.'] : []),
  ].join(' ')

// The ages "Forget keys older than..." offers, in seconds.
export const FORGET_AGES = [
  { label: '1 week', secs: 7 * 86_400 },
  { label: '1 month', secs: 30 * 86_400 },
  { label: '3 months', secs: 90 * 86_400 },
  { label: '1 year', secs: 365 * 86_400 },
] as const

export const forgotText = (n: number) =>
  n === 0 ? 'No keys were that old.' : `Forgot ${n} ${n === 1 ? 'key' : 'keys'}.`
