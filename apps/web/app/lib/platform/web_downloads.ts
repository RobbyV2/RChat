import { deleteDB, openDB, type DBSchema, type IDBPTransaction } from 'idb'
import type { BulkForum, Message } from '../api/gen'
import {
  checkedDownload,
  displayed,
  downloadable,
  localMatch,
  newDownload,
  validateBatch,
  type Destination,
  type Download,
  type Edition,
  type LocalFile,
  type LocalQuery,
} from '../offline/download'
import { idOk, type Scope } from '../offline/copy_layout'
import type { RoomSchedule } from '../offline/room_events'
import {
  forumEntries,
  forumText,
  storedBytes,
  type SavedForumEntry,
  type SavedMessage,
} from '../offline/forum'
import { packPages, unpackPage, type PackedPage } from '../offline/page_codec'
import { hashBlob } from '../sha256'
import type { OfflineOwner } from './offline_store'
import { offlineName, StaleCopy } from './web_offline_store'

type Key = [Scope, string, number]
type Page = PackedPage & { words: Uint8Array; roots: string[]; forum?: SavedForumEntry[] }
interface Library extends DBSchema {
  entries: { key: Scope; value: Download }
  pages: { key: Key; value: Page; indexes: { roots: string } }
  files: { key: Key; value: LocalFile }
}
type Writer = IDBPTransaction<Library, ['entries', 'pages', 'files'], 'readwrite'>
const last = Number.MAX_SAFE_INTEGER
const keys = (s: Scope, id: string, end = last) => IDBKeyRange.bound([s, id, 0], [s, id, end])
const prefix = (s: Scope) => IDBKeyRange.bound([s], [s, []])
const rootKey = (s: Scope, id: string, root: number) => JSON.stringify([s, id, root])
const nameOf = (owner: OfflineOwner) => offlineName(owner) + ':downloads'
export const eraseDownloads = (owner: OfflineOwner) => deleteDB(nameOf(owner))

// Per-page trigram filters skip decompression for pages that cannot contain a hit.
function trigrams(text: string, visit: (byte: number, bit: number) => boolean) {
  const s = text.toLowerCase()
  for (let i = 2; i < s.length; i++) {
    const n = (s.charCodeAt(i - 2) * 65599 + s.charCodeAt(i - 1)) * 65599 + s.charCodeAt(i)
    const h = Math.imul(n ^ (n >>> 16), 0x9e3779b1) >>> 17
    if (!visit(h >>> 3, 1 << (h & 7))) return false
  }
  return true
}

async function pagesFor(
  s: Scope,
  edition: Edition,
  rows: Message[],
  entries?: Map<number, SavedForumEntry>
) {
  const pages: Page[] = []
  let start = 0
  for await (const page of packPages(rows)) {
    const words = new Uint8Array(4096)
    const roots = new Set<string>()
    const forum: SavedForumEntry[] = []
    for (const m of rows.slice(start, start + page.n)) {
      const saved = entries?.get(m.id)
      if (saved) forum.push(saved)
      trigrams(saved ? forumText({ ...m, offlineForum: saved }) : m.content, (i, b) => {
        words[i] |= b
        return true
      })
      if (m.thread_root_id) roots.add(rootKey(s, edition.id, m.thread_root_id))
    }
    start += page.n
    pages.push({ ...page, words, roots: [...roots], ...(forum.length ? { forum } : {}) })
  }
  return pages
}
const bytes = (p: Page) => p.data.byteLength + p.words.byteLength + storedBytes(p.forum)

async function contents(s: Scope, page: Page): Promise<SavedMessage[]> {
  const rows = await unpackPage(page)
  const entries = page.forum && forumEntries(s, rows, page.forum)
  return rows.map(m => {
    const clean = downloadable(s, m)
    if (!clean) throw new Error('Unsupported offline message')
    const entry = entries?.get(m.id)
    return entry ? { ...clean, offlineForum: entry } : clean
  })
}

export type DownloadStore = Awaited<ReturnType<typeof openDownloads>>
export async function openDownloads(owner: OfflineOwner) {
  owner.signal.throwIfAborted()
  let closed = false
  function close() {
    closed = true
    owner.signal.removeEventListener('abort', close)
    db.close()
  }
  const db = await openDB<Library>(nameOf(owner), 1, {
    upgrade(db) {
      db.createObjectStore('entries')
      db.createObjectStore('pages').createIndex('roots', 'roots', { multiEntry: true })
      db.createObjectStore('files')
    },
    blocking: close,
    terminated: close,
  })
  if (owner.signal.aborted) close()
  const check = () => {
    owner.signal.throwIfAborted()
    if (closed) throw new Error('Downloads are closed')
  }
  check()
  owner.signal.addEventListener('abort', close, { once: true })

  async function get(scope: Scope) {
    check()
    const raw = await db.get('entries', scope)
    check()
    if (raw === undefined) return null
    const row = checkedDownload(raw)
    if (row.scope !== scope) throw new Error('Mismatched download')
    return row
  }
  async function current(d: Download) {
    if (d.denied || (await get(d.scope))?.revision !== d.revision) throw new StaleCopy()
  }

  async function write(
    scope: Scope,
    expected: Download | null,
    value: Download | null,
    apply: (tx: Writer) => Promise<unknown>,
    signal?: AbortSignal
  ) {
    check()
    signal?.throwIfAborted()
    const next = value ? checkedDownload({ ...value, revision: crypto.randomUUID() }) : null
    const tx: Writer = db.transaction(['entries', 'pages', 'files'], 'readwrite', {
      durability: 'strict',
    })
    const abort = () => {
      try {
        tx.abort()
      } catch {
        /* committed */
      }
    }
    owner.signal.addEventListener('abort', abort, { once: true })
    signal?.addEventListener('abort', abort, { once: true })
    try {
      const entries = tx.objectStore('entries')
      if (
        (await entries.get(scope))?.revision !== expected?.revision ||
        (next && next.scope !== scope)
      )
        throw new StaleCopy()
      await Promise.all([
        apply(tx),
        next ? entries.put(next, scope) : entries.delete(scope),
        tx.done,
      ])
      return next
    } catch (e) {
      abort()
      await tx.done.catch(() => {})
      throw e
    } finally {
      owner.signal.removeEventListener('abort', abort)
      signal?.removeEventListener('abort', abort)
    }
  }

  function drop(tx: Writer, range: IDBKeyRange) {
    return Promise.all([
      tx.objectStore('pages').delete(range),
      tx.objectStore('files').delete(range),
    ])
  }

  async function start(
    target: Destination,
    now: number,
    fileLimit: number,
    expected: Download | null
  ) {
    const next = newDownload(target, now, fileLimit, expected?.saved ?? null)
    if (expected && (expected.server !== target.server || expected.scope !== target.scope))
      throw new StaleCopy()
    return (await write(target.scope, expected, next, async tx => {
      if (expected?.pending) await drop(tx, keys(target.scope, expected.pending.id))
    }))!
  }

  async function append(
    d: Download,
    batch: Message[],
    next: number | null,
    now: number,
    files: LocalFile[] = [],
    signal?: AbortSignal,
    skip: (m: Message) => boolean = () => false,
    forum?: BulkForum | null
  ) {
    validateBatch(d, batch, next)
    const { scope } = d
    const copy = { ...d.pending! }
    const entries = forum && forumEntries(scope, batch, forum.entries)
    if (forum) {
      copy.bytes += storedBytes(forum.config) - storedBytes(copy.forum)
      copy.forum = forum.config
    }
    const rows: Message[] = []
    const attached = new Map<number, Message>()
    for (const raw of batch) {
      const m = downloadable(scope, raw)
      if (!m || skip(m)) {
        copy.omitted++
        continue
      }
      rows.push(m)
      if (m.media && !m.media.removed && copy.fileLimit) attached.set(m.id, m)
      copy.first = copy.held ? Math.min(copy.first, m.created_at) : m.created_at
      copy.last = Math.max(copy.last, m.created_at)
      copy.held++
    }
    for (const f of files) {
      const m = attached.get(f.id)?.media
      if (
        !m ||
        m.kind !== 'server' ||
        f.blob.size > copy.fileLimit ||
        (m.size !== null && f.blob.size !== m.size) ||
        (m.sha256 && f.hash !== m.sha256) ||
        (await hashBlob(f.blob)) !== f.hash
      )
        throw new Error('Damaged attachment')
      attached.delete(f.id)
      copy.files += f.blob.size
    }
    copy.missing += attached.size
    const packed = await pagesFor(scope, copy, rows, entries ?? undefined)
    for (const p of packed) copy.bytes += bytes(p)
    copy.before = next
    if (next === null) copy.synced = now
    const value = next === null ? { ...d, saved: copy, pending: null } : { ...d, pending: copy }
    return (await write(
      scope,
      d,
      value,
      async tx => {
        const work: Promise<unknown>[] = []
        if (d.saved && !next) work.push(drop(tx, keys(scope, d.saved.id)))
        for (const p of packed) work.push(tx.objectStore('pages').add(p, [scope, copy.id, p.first]))
        for (const f of files) work.push(tx.objectStore('files').add(f, [scope, copy.id, f.id]))
        await Promise.all(work)
      },
      signal
    ))!
  }

  async function* scan(d: Download, q: LocalQuery = {}): AsyncGenerator<SavedMessage[]> {
    const edition = displayed(d)
    const { scope } = d
    let end = (q.before ?? last) - (q.before ? 1 : 0)
    let held = 0
    while (end > 0) {
      q.signal?.throwIfAborted()
      await current(d)
      const cursor = await db
        .transaction('pages')
        .store.openCursor(keys(scope, edition.id, end), 'prev')
      if (!cursor) break
      const p = cursor.value
      if (
        !idOk(p.first) ||
        cursor.key[2] !== p.first ||
        !(p.words instanceof Uint8Array) ||
        p.words.length !== 4096
      )
        throw new Error('Invalid download index')
      end = p.first - 1
      held += p.n
      if (q.text && !trigrams(q.text, (i, b) => !!(p.words[i] & b))) continue
      const rows = (await contents(scope, p)).filter(m => localMatch(m, q))
      await current(d)
      q.signal?.throwIfAborted()
      if (rows.length) yield rows
    }
    if (!q.before && held !== edition.held) throw new Error('Incomplete download')
  }

  async function file(d: Download, id: number) {
    await current(d)
    const saved = await db.get('files', [d.scope, displayed(d).id, id])
    if (!saved) return null
    if (
      saved.id !== id ||
      !(saved.blob instanceof Blob) ||
      (await hashBlob(saved.blob)) !== saved.hash
    )
      throw new Error('Damaged attachment')
    await current(d)
    return saved.blob
  }

  // Only check the keys for a visible page. Reading, hashing and decoding
  // the actual bytes can wait until the reader chooses a file.
  async function fileIds(d: Download, ids: number[]) {
    await current(d)
    const copy = displayed(d)
    const tx = db.transaction('files')
    const keys = await Promise.all(ids.map(id => tx.store.getKey([d.scope, copy.id, id])))
    await current(d)
    return new Set(keys.flatMap(key => (key ? [key[2]] : [])))
  }

  // Apply withdrawals to both generations so a refresh cannot restore a deleted row.
  async function change(
    d: Download,
    ids: number[],
    transform: (m: Message) => Message | null,
    cascade = false
  ) {
    const { scope } = d
    const next = structuredClone(d)
    const targets = new Set(ids)
    const removed: Key[] = []
    const deleted: Key[] = []
    const added: [Key, Page][] = []
    for (const copy of [next.saved, next.pending]) {
      if (!copy) continue
      const found = new Map<number, Page>()
      const includePage = async (id: number) => {
        const page = await db
          .transaction('pages')
          .store.openCursor(keys(scope, copy.id, id), 'prev')
        if (page && page.value.last >= id) found.set(page.value.first, page.value)
      }
      for (const id of ids) {
        await includePage(id)
        if (cascade) {
          for (const p of await db.getAllFromIndex('pages', 'roots', rootKey(scope, copy.id, id)))
            found.set(p.first, p)
        }
      }
      // The opening and the withdrawn reply can live in different compressed
      // pages. Repack both in this generation's existing atomic change.
      const withdrawals = new Map<number, Set<number>>()
      if (cascade && copy.forum) {
        for (const p of found.values()) {
          if (!p.roots.length || !ids.some(id => id >= p.first && id <= p.last)) continue
          for (const row of await contents(scope, p)) {
            const root = row.thread_root_id
            if (root === null || targets.has(root) || !targets.has(row.id)) continue
            let replies = withdrawals.get(root)
            if (!replies) withdrawals.set(root, (replies = new Set()))
            replies.add(row.id)
          }
        }
        for (const root of withdrawals.keys()) await includePage(root)
      }
      for (const p of found.values()) {
        const keep: Message[] = []
        const entries = new Map<number, SavedForumEntry>()
        for (const row of await contents(scope, p)) {
          const m = targets.has(row.id)
            ? transform(row)
            : row.thread_root_id && targets.has(row.thread_root_id) && cascade
              ? null
              : row
          const clean = m && downloadable(scope, m)
          if (clean) {
            keep.push(clean)
            const entry = row.offlineForum
            if (entry) {
              const replies = withdrawals.get(clean.id)
              const post = entry.post
              if (replies && post) {
                post.reply_count = Math.max(0, post.reply_count - replies.size)
                if (post.answer_id !== null && replies.has(post.answer_id)) {
                  post.answer_id = null
                  post.solved = false
                }
              }
              entries.set(clean.id, entry)
            }
          } else copy.held--
          if (row.media && row.media.id !== clean?.media?.id) {
            const key: Key = [scope, copy.id, row.id]
            const f = await db.get('files', key)
            if (f) {
              copy.files -= f.blob.size
              removed.push(key)
            }
          }
        }
        copy.bytes -= bytes(p)
        deleted.push([scope, copy.id, p.first])
        for (const page of await pagesFor(scope, copy, keep, entries)) {
          added.push([[scope, copy.id, page.first], page])
          copy.bytes += bytes(page)
        }
      }
    }
    return write(scope, d, next, async tx => {
      const pages = tx.objectStore('pages')
      await Promise.all([
        ...deleted.map(k => pages.delete(k)),
        ...removed.map(k => tx.objectStore('files').delete(k)),
        ...added.map(([k, p]) => pages.put(p, k)),
      ])
    })
  }

  return {
    get,
    start,
    append,
    async saveSchedule(d: Download, schedule: RoomSchedule, now: number, signal: AbortSignal) {
      if (!d.pending || d.denied) throw new StaleCopy()
      const saved = { ...d.pending, schedule, bytes: storedBytes(schedule), synced: now }
      return (await write(
        d.scope,
        d,
        { ...d, saved, pending: null },
        tx => drop(tx, prefix(d.scope)),
        signal
      ))!
    },
    scan,
    file,
    fileIds,
    close,
    change,
    async list() {
      check()
      const result = (await db.getAll('entries')).map(checkedDownload)
      check()
      return result
    },
    deny: (d: Download) => write(d.scope, d, { ...d, denied: true }, async () => {}),
    remove: (d: Download) => write(d.scope, d, null, tx => drop(tx, prefix(d.scope))),
    clearFiles(d: Download) {
      const strip = (copy: Edition | null) =>
        copy && { ...copy, files: 0, fileLimit: 0, missing: 0 }
      return write(d.scope, d, { ...d, saved: strip(d.saved), pending: strip(d.pending) }, tx =>
        tx.objectStore('files').delete(prefix(d.scope))
      )
    },
  }
}
