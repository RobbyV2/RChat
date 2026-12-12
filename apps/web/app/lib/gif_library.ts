// A profile's own GIF files. Only a local File can enter the library. The name used for
// finding it, its favorites and recent picks never become part of an attachment.
import { fmtSize, toHex } from './bytes'
import type { AccountSession } from './client/session'
import type { P2pApp } from './p2p/app/runtime'
import { digest } from './p2p/hashing'
import { cleanFile, DetailsStay, type PhotoModule } from './photo_details'
import type { RecordStore } from './platform/records'
import { webRecords } from './platform/web_records'
import { anything, bool, int, lit, obj, str, type Infer } from './schema'
import { completeGif, downloadName, PREVIEW_MAX } from './sniff'

export const GIF_LIBRARY = {
  count: 100,
  bytes: 96 * 1024 * 1024,
  file: PREVIEW_MAX,
  batch: 12,
  label: 72,
  axis: 2048,
  area: 2_000_000,
  frames: 300,
  pixels: 60_000_000,
} as const

const TYPE = 'image/gif'
const BAD_FILE = 'Choose a complete GIF file.'
const TOO_LARGE = `Choose a GIF up to ${fmtSize(GIF_LIBRARY.file)}.`
const TOO_COMPLEX = 'Choose a smaller GIF or one with fewer frames.'
const FULL = 'Your GIF library is full. Remove a GIF to make room.'
const MISSING = 'This GIF is unavailable. Import it again.'
const UNAVAILABLE = 'Open the GIF picker again in this profile.'
const INVALID_NAME = 'Enter a name for this GIF.'

class LibraryProblem extends Error {}

export const gifProblem = (e: unknown) =>
  e instanceof LibraryProblem || e instanceof DetailsStay
    ? e.message
    : 'Could not open or save this GIF. Check device storage and try again.'

export function gifLabel(name: string): string {
  const plain = downloadName(name.slice(0, 256))
    .replace(/\.gif$/i, '')
    .replace(/[_.\s-]+/g, ' ')
    .trim()
  return Array.from(plain).slice(0, GIF_LIBRARY.label).join('').trim() || 'GIF'
}

const folded = (text: string) =>
  text
    .normalize('NFKD')
    .toLowerCase()
    .replace(/\p{M}/gu, '')
    .replace(/[_.\s-]+/g, ' ')
    .trim()

export type GifFilter = 'all' | 'favorites' | 'recent'

export interface LibraryGif {
  readonly id: string
  readonly label: string
  readonly favorite: boolean
  readonly used: number | null
  readonly bytes: number
  // Both pictures come from the same bounded, checked bytes.
  picture(signal?: AbortSignal): Promise<{ still: Blob; animation: Blob; frames: number }>
}

export interface GifCollection {
  items: LibraryGif[]
  bytes: number
  durable: boolean
  unreadable: number
}

export function findGifs(items: readonly LibraryGif[], query: string, filter: GifFilter) {
  const words = folded(query.slice(0, 128)).split(' ')
  const found = items.filter(g => {
    if (filter === 'favorites' && !g.favorite) return false
    if (filter === 'recent' && g.used === null) return false
    const name = folded(g.label)
    return words.every(word => name.includes(word))
  })
  if (filter === 'recent') found.sort((a, b) => (b.used ?? 0) - (a.used ?? 0))
  return found
}

const savedGif = obj({
  v: lit(1),
  id: str({ min: 64, max: 64 }).refine(s => /^[0-9a-f]+$/.test(s), 'a GIF id'),
  at: int({ min: 0 }),
  used: int({ min: 0 }).nullable(),
  favorite: bool,
  label: str({ min: 1, max: GIF_LIBRARY.label * 2 }).refine(
    s => gifLabel(s) === s,
    'a local GIF name'
  ),
  blob: anything
    .refine(
      b => b instanceof Blob && b.type === TYPE && b.size > 0 && b.size <= GIF_LIBRARY.file,
      'a GIF file'
    )
    .map(b => b as Blob),
})

type SavedGif = Infer<typeof savedGif>

const checked = (bytes: Uint8Array) => {
  if (bytes.byteLength > GIF_LIBRARY.file) throw new LibraryProblem(TOO_LARGE)
  const gif = completeGif(bytes)
  if (!gif) throw new LibraryProblem(BAD_FILE)
  const { w, h, frames } = gif
  if (
    w > GIF_LIBRARY.axis ||
    h > GIF_LIBRARY.axis ||
    w * h > GIF_LIBRARY.area ||
    frames > GIF_LIBRARY.frames ||
    w * h * frames > GIF_LIBRARY.pixels
  )
    throw new LibraryProblem(TOO_COMPLEX)
  return gif
}

const fileOf = (bytes: BlobPart) =>
  new File([bytes], 'animation.gif', { type: TYPE, lastModified: 0 })

const prepare = async (file: File, photos?: () => Promise<PhotoModule>) => {
  if (file.size > GIF_LIBRARY.file) throw new LibraryProblem(TOO_LARGE)
  let bytes = new Uint8Array(await file.arrayBuffer())
  if (checked(bytes).details) {
    // Drop comments, editor information and private application blocks on import.
    const clean = await cleanFile(fileOf(bytes), false, photos)
    bytes = new Uint8Array(await clean.arrayBuffer())
    if (checked(bytes).details) throw new LibraryProblem(BAD_FILE)
  }
  return { id: toHex(await digest(bytes)), blob: new Blob([bytes], { type: TYPE }) }
}

const picture = async (g: SavedGif) => {
  const bytes = new Uint8Array(await g.blob.arrayBuffer())
  const info = checked(bytes)
  if (info.details || toHex(await digest(bytes)) !== g.id) throw new LibraryProblem(MISSING)
  // Keep a nameless view of the original immutable bytes. The digest buffer can
  // be reclaimed even if the tile stays visible for the life of the picker.
  const animation = g.blob.slice(0, g.blob.size, TYPE)
  const still = new Blob([animation.slice(0, info.first), new Uint8Array([0x3b])], { type: TYPE })
  return { still, animation, frames: info.frames }
}

const parse = (raw: readonly unknown[]) => {
  const items: SavedGif[] = []
  let bytes = 0
  for (const row of raw) {
    const r = savedGif.parse(row)
    if (!r.ok || items.length >= GIF_LIBRARY.count || bytes + r.value.blob.size > GIF_LIBRARY.bytes)
      continue
    bytes += r.value.blob.size
    items.push(r.value)
  }
  return { items, bytes, unreadable: raw.length - items.length }
}

export interface GifLibrary {
  list(): Promise<GifCollection>
  add(file: File): Promise<'added' | 'known'>
  update(id: string, changes: { label?: string; favorite?: boolean }): Promise<void>
  used(id: string): Promise<void>
  remove(id: string): Promise<void>
  clear(): Promise<void>
  attachment(id: string): Promise<File>
}

// Keep only one file in the cleaner at a time. A bad file does not undo good imports.
export async function importGifs(library: GifLibrary, files: ArrayLike<File>, live: () => boolean) {
  let added = 0
  let known = 0
  let skipped = Math.max(0, files.length - GIF_LIBRARY.batch)
  let reason = skipped ? `Choose up to ${GIF_LIBRARY.batch} files at a time.` : null
  // The picker clears its input as soon as we return a promise. Keep only a bounded
  // snapshot, even when the desktop file chooser gave us a whole folder.
  const batch = Array.from(
    { length: Math.min(files.length, GIF_LIBRARY.batch) },
    (_, i) => files[i]
  )
  for (const file of batch) {
    if (!live()) break
    try {
      if ((await library.add(file)) === 'added') added++
      else known++
    } catch (e) {
      skipped++
      reason ??= gifProblem(e)
    }
  }
  return { added, known, skipped, reason }
}

const libraryName = (origin: string, who: string, slot: string | null, ik: string | null) =>
  `rchat_gif_library:${JSON.stringify([origin, who, slot, ik])}`

export const removePeerGifs = (
  origin: string,
  who: string,
  slot: string,
  ik: string,
  store: RecordStore = webRecords
) => store.remove(libraryName(origin, who, slot, ik))

// An identity shares a library between its rooms and DMs, separate from hosted conversations.
// Include the exact origin and identity key so even a reused local slot starts empty.
export function openGifLibrary(
  account: AccountSession,
  app: P2pApp | null,
  store: RecordStore = webRecords,
  photos?: () => Promise<PhotoModule>
): GifLibrary | null {
  const { me, guest } = account.store.getState()
  const ik = app?.useP2p.getState().me ?? null
  if (guest || !me || (app && (!ik || app.owner !== account || !app.isCurrent()))) return null
  const who = me.username
  const origin = account.conn.origin
  const mark = account.lifetime.sessionMark()
  const table = store.open<SavedGif>(libraryName(origin, who, app?.localId ?? null, ik))
  const active = () => {
    const owner = account.store.getState()
    if (
      mark.aborted ||
      account.conn.origin !== origin ||
      owner.guest ||
      owner.me?.username !== who ||
      (app && (!app.isCurrent() || app.useP2p.getState().me !== ik))
    )
      throw new LibraryProblem(UNAVAILABLE)
  }
  const read = async () => {
    active()
    const rows = await table.list({ limit: GIF_LIBRARY.count + 1 })
    active()
    return parse(rows)
  }
  const edit = (id: string, change: (g: SavedGif) => SavedGif) =>
    table.revise(GIF_LIBRARY.count, raw => {
      active()
      const found = parse(raw).items.find(g => g.id === id)
      if (!found) throw new LibraryProblem(MISSING)
      return change(found)
    })
  // Hash one preview at a time. Paging and typing can replace the entire grid
  // while a read is in flight. Skip abandoned tiles before reading another Blob.
  let previews = Promise.resolve()
  const preview = (gif: SavedGif, signal?: AbortSignal) => {
    const pending = previews.then(async () => {
      active()
      signal?.throwIfAborted()
      const result = await picture(gif)
      active()
      signal?.throwIfAborted()
      return result
    })
    previews = pending.then(
      () => {},
      () => {}
    )
    return pending
  }
  return {
    async list() {
      const durable = await table.durable()
      const collection = await read()
      return {
        ...collection,
        durable,
        items: collection.items.map(g => ({
          id: g.id,
          label: g.label,
          favorite: g.favorite,
          used: g.used,
          bytes: g.blob.size,
          picture: signal => preview(g, signal),
        })),
      }
    },
    async add(file) {
      active()
      const { id, blob } = await prepare(file, photos)
      const label = gifLabel(file.name)
      let added = false
      await table.revise(GIF_LIBRARY.count, raw => {
        active()
        const { items, bytes, unreadable } = parse(raw)
        if (items.some(g => g.id === id)) return null
        if (
          unreadable ||
          items.length >= GIF_LIBRARY.count ||
          bytes + blob.size > GIF_LIBRARY.bytes
        )
          throw new LibraryProblem(FULL)
        added = true
        return { v: 1, id, at: account.time.now(), blob, label, used: null, favorite: false }
      })
      return added ? 'added' : 'known'
    },
    update(id, { label, favorite }) {
      if (label !== undefined && !label.trim())
        return Promise.reject(new LibraryProblem(INVALID_NAME))
      return edit(id, g => ({
        ...g,
        label: label === undefined ? g.label : gifLabel(label),
        favorite: favorite ?? g.favorite,
      }))
    },
    used: id => edit(id, g => ({ ...g, used: account.time.now() })),
    async remove(id) {
      active()
      await table.delete([id])
    },
    async clear() {
      active()
      await table.clear()
    },
    async attachment(id) {
      const found = (await read()).items.find(g => g.id === id)
      if (!found) throw new LibraryProblem(MISSING)
      const { animation } = await picture(found)
      active()
      return fileOf(animation)
    },
  }
}
