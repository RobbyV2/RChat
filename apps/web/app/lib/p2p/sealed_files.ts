import { core } from './core_load'
import { fileKey, type P2pDatabase, type PartRecord } from './db'
import { sealingOf } from './sealed_db'

// File blocks stored sealed. A file that a room or DM storing its events sealed refers to (any
// file while the site requires sealing everywhere) has each block stored as a device record, AAD
// `deviceAad('blob_parts', '<h>/<block>', '')`. A file is stored once whichever rooms refer to
// it, so one sealed room is enough. Blocks stored sealed stay sealed; opening such a file puts
// its plain bytes together in memory.
export const PART_STORE = 'blob_parts'

// Whether file `h` is stored sealed on `db` now: some sealed room or DM refers to it, or
// `room`, the one it is stored for, is sealed.
export async function sealsFile(db: P2pDatabase, h: string, room?: string): Promise<boolean> {
  const sealing = sealingOf(db)
  if (!sealing) return false
  const sealed = sealing.fileSealed(room)
  if (sealed !== undefined) return sealed
  // The attachment index contains only references to this hash. An evicted
  // header can retain a cleanup reference after its live file key is gone.
  const raw = sealing.stored as unknown as P2pDatabase
  const index = raw.transaction('events').store.index('att')
  for (let c = await index.openCursor(h); c; c = await c.continue()) {
    const { room, sender, files } = c.value
    if (sealing.on(room) && files?.includes(fileKey(room, sender, h))) return true
  }
  return false
}

// The record block `block` of file `h` is stored as: sealed when `sealed`.
export async function storedPart(
  db: object,
  h: string,
  block: number,
  bytes: Uint8Array,
  sealed: boolean
): Promise<PartRecord> {
  if (!sealed) return { h, block, data: new Blob([bytes as BlobPart]) }
  const key = core().partKey(h, block)
  if (key === undefined) throw new Error('Invalid file block')
  const record = await sealingOf(db)?.sealBytes(PART_STORE, key, '', bytes)
  if (!record) throw new Error('Device key unavailable')
  return { h, block, data: new Blob([record as BlobPart]), sealed: true }
}

// The bytes a stored part holds; null for a sealed one that doesn't open.
export async function partBytes(db: object, p: PartRecord): Promise<Uint8Array | null> {
  const bytes = new Uint8Array(await p.data.arrayBuffer())
  if (p.sealed !== true) return bytes
  const sealing = sealingOf(db)
  const key = core().partKey(p.h, p.block)
  return sealing && key !== undefined ? sealing.openBytes(PART_STORE, key, '', bytes) : null
}

// A stored part's data as the app reads it: the stored Blob, or the opened bytes of a sealed one.
export async function partData(db: object, p: PartRecord): Promise<Blob | null> {
  if (p.sealed !== true) return p.data
  const bytes = await partBytes(db, p)
  return bytes && new Blob([bytes as BlobPart])
}
