// The byte formats of the encryption key backup: the header sealed to the backup phrase's key,
// the keys its items are sealed under, and how a group's epochs split into items.
import { expand } from '@noble/hashes/hkdf.js'
import { sha256 } from '@noble/hashes/sha2.js'
import { arr, int, obj, orNull, str, type Infer } from '../schema'
import { cat, lp, u32 } from './bytes'

// Most epochs one item holds.
export const RUN_MAX = 256
export type ItemKind = 'epochs' | 'trust'
export const TRUST_ITEM = 'trust'

// The HPKE info a header is sealed under: `lp("rchat e2ee header v1") || lp(username) || u32
// version`.
export const headerInfo = (username: string, version: number) =>
  cat(lp('rchat e2ee header v1'), lp(username), u32(version))

// The key of one item: HKDF-Expand(items_key, lp("rchat e2ee item v1") || lp(username) ||
// lp(kind) || lp(item) || u32 version, 32).
export const itemKey = (
  itemsKey: Uint8Array,
  username: string,
  kind: ItemKind,
  item: string,
  version: number
) =>
  expand(
    sha256,
    itemsKey,
    cat(lp('rchat e2ee item v1'), lp(username), lp(kind), lp(item), u32(version)),
    32
  )

const aes = (key: Uint8Array) =>
  crypto.subtle.importKey('raw', key.slice().buffer, { name: 'AES-GCM' }, false, [
    'encrypt',
    'decrypt',
  ])

// The 12-byte nonce, then `plain` under AES-256-GCM.
export const sealItem = async (
  key: Uint8Array,
  plain: Uint8Array,
  nonce: Uint8Array = crypto.getRandomValues(new Uint8Array(12))
) =>
  cat(
    nonce,
    new Uint8Array(
      await crypto.subtle.encrypt(
        { name: 'AES-GCM', iv: nonce.slice().buffer },
        await aes(key),
        plain.slice().buffer
      )
    )
  )

// What `sealItem` sealed; null when it doesn't open under `key`.
export const openItem = async (key: Uint8Array, sealed: Uint8Array) => {
  if (sealed.length < 28) return null
  try {
    return new Uint8Array(
      await crypto.subtle.decrypt(
        { name: 'AES-GCM', iv: sealed.slice(0, 12).buffer },
        await aes(key),
        sealed.slice(12).buffer
      )
    )
  } catch {
    return null
  }
}

const ITEMS_KEY = obj({ version: int(), key: str() })

// The header as it opens: the account's identity key and every items key, newest first.
export const HEADER = obj({
  v: int(),
  identity_sk: str(),
  identity_seq: int(),
  items_keys: arr(ITEMS_KEY, { max: 10_000 }),
})
export type Header = Infer<typeof HEADER>

const EPOCH = obj({ s: str(), start: int(), end: orNull(int()) })

// An `epochs` item: the content secrets of epochs `from..=to` of a group, with their times.
export const EPOCHS = obj({
  v: int(),
  group: str(),
  from: int(),
  to: int(),
  epochs: arr(EPOCH, { max: RUN_MAX }),
})
export type EpochsItem = Infer<typeof EPOCHS>

export interface KeptEpoch {
  epoch: number
  content: string
  start: number
  end: number | null
}

export const itemName = (gid: string, from: number) => `${gid}:${from}`

// A group's epochs as items: contiguous runs, each within one block of `RUN_MAX` epochs, so the
// same epochs always make the same items and a new item starts at a gap.
export const runsOf = (gid: string, kept: readonly KeptEpoch[]): EpochsItem[] => {
  const sorted = [...kept].sort((a, b) => a.epoch - b.epoch)
  const out: EpochsItem[] = []
  for (const e of sorted) {
    const last = out.at(-1)
    const joins =
      last &&
      last.to + 1 === e.epoch &&
      Math.floor(last.from / RUN_MAX) === Math.floor(e.epoch / RUN_MAX)
    const entry = { s: e.content, start: e.start, end: e.end }
    if (joins) {
      last.to = e.epoch
      last.epochs.push(entry)
    } else if (!last || last.to !== e.epoch) {
      out.push({ v: 1, group: gid, from: e.epoch, to: e.epoch, epochs: [entry] })
    }
  }
  return out
}
