import { localKeys, readLocal, writeLocal } from '../instances'
import { digestHex as fileDigest, validSha256 } from '../sha256'
import { viewingKey } from '../viewing'
import { VIEW_LIMITS } from './ui/catalog'
import { arr, bool, int, jsonOr, obj, str } from '../schema'
import { previewIdentifier } from './preview_definition'

// An alias a remembered app answers, so its invocation stays local before the app loads.
export type SavedAlias = { slash: string; argument: boolean }
export type SavedPreview = { name: string; revision: string; size: number; aliases?: SavedAlias[] }
type Connection = Parameters<typeof viewingKey>[2]
const prefix = (account: string, server: string, conn?: Connection) =>
  viewingKey(account, ['app-files', server], conn) + ':'
const keyFor = (account: string, server: string, revision: string, conn?: Connection) =>
  prefix(account, server, conn) + revision
const maxFiles = 16
export { fileDigest }

const ALIAS = obj({ slash: str().refine(previewIdentifier, 'a local alias'), argument: bool })
const STORED_FILE = obj({
  name: str({ max: 1024 }),
  raw: str({ max: VIEW_LIMITS.chars }),
  size: int({ min: 0, max: VIEW_LIMITS.chars }),
  aliases: arr(ALIAS, { max: 100 }).optional(),
})

const storedFile = (key: string) => {
  try {
    const text = readLocal(key)
    if (!text || text.length > VIEW_LIMITS.chars * 6 + 16384) return null
    return jsonOr(text, STORED_FILE, null)
  } catch {
    /* Discard unreadable local definitions. */
  }
  return null
}

export const savedPreviews = (
  account: string,
  server: string,
  conn?: Connection
): SavedPreview[] => {
  const group = prefix(account, server, conn)
  return localKeys(group)
    .slice(0, maxFiles)
    .flatMap(key => {
      const revision = key.slice(group.length)
      if (!validSha256(revision)) return []
      const entry = storedFile(key)
      return entry
        ? [{ name: entry.name, revision, size: entry.size, aliases: entry.aliases ?? [] }]
        : []
    })
}

export const readSavedPreview = (
  account: string,
  server: string,
  revision: string,
  conn?: Connection
) => {
  const entry = storedFile(keyFor(account, server, revision, conn))
  if (!entry || !validSha256(revision)) throw new Error('Choose this app definition again.')
  const bytes = new TextEncoder().encode(entry.raw)
  if (bytes.length !== entry.size || fileDigest(bytes) !== revision)
    throw new Error('Choose this app definition again.')
  return entry.raw
}

export const storePreview = (
  account: string,
  server: string,
  file: SavedPreview,
  raw: string,
  aliases: SavedAlias[],
  conn?: Connection
) => {
  const key = keyFor(account, server, file.revision, conn)
  if (!readLocal(key) && localKeys(prefix(account, server, conn)).length >= maxFiles) return false
  const checked = STORED_FILE.parse({ name: file.name, size: file.size, raw, aliases })
  if (!checked.ok) return false
  const bytes = new TextEncoder().encode(raw)
  if (bytes.length !== file.size || fileDigest(bytes) !== file.revision) return false
  const encoded = JSON.stringify(checked.value)
  return writeLocal(key, encoded) && readLocal(key) === encoded
}

export const removePreviewFile = (
  account: string,
  server: string,
  revision: string,
  conn?: Connection
) => writeLocal(keyFor(account, server, revision, conn), null)
