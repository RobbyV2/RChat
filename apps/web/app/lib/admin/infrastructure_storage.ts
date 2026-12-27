import type { Op } from '../api/ops'
import { bool, decoded, exactObject, int, lit, obj, str, type Infer } from '../schema'
import { filecoinStatus, sameTierPolicy } from './storage_tiers'

export const storeLabels = {
  instance: 'This site',
  ipfs: 'IPFS',
  arweave: 'Arweave',
  own: 'Uploader’s own node',
  peers: 'Peer to peer',
}

export const fileLabels = {
  attachment: 'Attachments',
  voice_message: 'Voice messages',
  account_picture: 'Account pictures',
  account_animation: 'Account animations',
  member_picture: 'Member pictures',
  server_picture: 'Server pictures',
  banner: 'Banners',
  emoji: 'Emoji',
  sticker: 'Stickers',
  preview_image: 'Link preview images',
  backup: 'Backups',
  history_archive: 'History archives',
  client_build: 'Web client build',
}

export type Store = keyof typeof storeLabels
export const stores = Object.keys(storeLabels) as Store[]
type FileClass = keyof typeof fileLabels
const classes = Object.keys(fileLabels)

// The write replaces this document in full. The API returns file classes
// and destinations as strings. Refuse unfamiliar values instead of dropping them.
const store = decoded<Store>(
  value =>
    typeof value === 'string' && Object.hasOwn(storeLabels, value) ? (value as Store) : null,
  'a known destination'
)
const destinations = store
  .array({ max: stores.length })
  .refine(values => new Set(values).size === values.length, 'distinct destinations')
const days = int({ min: 0, max: 65535 })
const tiers = exactObject(obj({ warm_after_days: days, cold_after_days: days.nullable() }))
const rule = exactObject(
  obj({
    class: decoded<FileClass>(
      value =>
        typeof value === 'string' && Object.hasOwn(fileLabels, value) ? (value as FileClass) : null,
      'a known file type'
    ),
    allowed: destinations,
    default: store,
    forced: store.nullable(),
    clear_when_public: bool,
    tiers: tiers.nullable(),
    also_pin_remote: bool,
  })
)

export type StorageRule = Infer<typeof rule>
export const storageStatus = obj({
  backend: decoded<'database' | 's3'>(
    v => (v === 'database' || v === 's3' ? v : null),
    'a storage backend'
  ),
  ready: destinations,
  filecoin: filecoinStatus,
  placement: exactObject(
    obj({
      v: lit(1),
      rows: rule
        .array({ max: classes.length })
        .refine(
          rows =>
            new Set(rows.map(r => r.class)).size === classes.length &&
            rows.every(row => !ruleProblem(row)),
          'one valid rule per file type'
        ),
    })
  ),
  overridden_servers: int({ min: 0 }),
})
export type StorageStatus = Infer<typeof storageStatus>
const storageReply = obj({ locked: str().array(), storage: storageStatus })
export type StorageReply = Infer<typeof storageReply>

// The generated API decoder intentionally drops unknown object fields. A
// full-table editor must check the raw reply before that can happen, including
// on the final read before a save and the snapshot returned by the write.
export function storageOperation<P, Q, B>(
  source: Op<P, Q, B, unknown, false>
): Op<P, Q, B, StorageReply, false> {
  return { ...source, ok: storageReply }
}

// Editing one class writes all classes. Refuse to send an old snapshot over
// a newer policy, including changes to a row the operator has not opened.
export function checkStorageEdit(before: StorageStatus, fresh: StorageReply) {
  if (fresh.locked.includes('storage_placement'))
    throw new Error('The server configuration controls storage rules.')
  const current = fresh.storage
  if (
    before.backend !== current.backend ||
    !sameTierPolicy(before.filecoin, current.filecoin) ||
    JSON.stringify(before.placement) !== JSON.stringify(current.placement) ||
    JSON.stringify(before.ready) !== JSON.stringify(current.ready)
  )
    throw new Error(
      'Storage rules or destinations changed. Close this editor and refresh before trying again.'
    )
}

export function publicCopy(row: StorageRule, store: Store) {
  if (row.class === 'history_archive') return store === 'ipfs'
  return (
    !['attachment', 'voice_message', 'preview_image', 'backup'].includes(row.class) &&
    ['ipfs', 'arweave', 'own'].includes(store)
  )
}

export function ruleProblem(row: StorageRule) {
  if (!row.allowed.includes(row.default)) return 'Choose an allowed default.'
  if (row.forced && !row.allowed.includes(row.forced))
    return 'Choose an allowed forced destination.'
  if ((row.tiers || row.also_pin_remote) && !row.allowed.includes('ipfs'))
    return 'Remove Filecoin tiers and extra pins before removing IPFS.'
  if (row.tiers && !tiers.parse(row.tiers).ok) return 'Enter whole numbers of days from 0 to 65535.'
  if (row.tiers?.cold_after_days != null && row.tiers.cold_after_days <= row.tiers.warm_after_days)
    return 'Choose a later day for cold storage.'
  if (row.clear_when_public && !row.allowed.some(s => publicCopy(row, s)))
    return 'Turn off public unencrypted copies first.'
  return null
}

export function editRule(status: StorageStatus, next: StorageRule, confirmSchedule = false) {
  const before = status.placement.rows.find(row => row.class === next.class)
  if (!before || !rule.parse(next).ok || ruleProblem(next)) return null
  if (
    next.also_pin_remote !== before.also_pin_remote ||
    (JSON.stringify(next.tiers) !== JSON.stringify(before.tiers) &&
      next.tiers &&
      (!status.filecoin.enabled || !confirmSchedule))
  )
    return null
  const ready = (s: Store) => status.ready.includes(s)
  if (
    next.allowed.some(s => !before.allowed.includes(s) && !ready(s)) ||
    (next.default !== before.default && !ready(next.default)) ||
    (next.forced && next.forced !== before.forced && !ready(next.forced)) ||
    (next.clear_when_public &&
      !before.clear_when_public &&
      !next.allowed.some(s => ready(s) && publicCopy(next, s)))
  )
    return null
  return JSON.stringify({
    v: status.placement.v,
    rows: status.placement.rows.map(row => (row === before ? next : row)),
  })
}
