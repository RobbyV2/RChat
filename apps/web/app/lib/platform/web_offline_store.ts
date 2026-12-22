import { deleteDB, openDB, type DBSchema } from 'idb'
import type { Message } from '../api/gen'
import {
  applyUpdate,
  emptyCopy,
  gaps,
  idOk,
  partOf,
  scopeOf,
  type Part,
  type Scope,
} from '../offline/copy_layout'
import { packPages, unpackPage, type PackedPage } from '../offline/page_codec'
import { DEFAULT_RETENTION, MIB, deviceLimit, plan, type ScopeState } from '../offline/retention'
import { lastingMessage } from '../selection'
import {
  allScopes,
  SCOPE_PAGE_SIZE,
  type Change,
  type OfflineOwner,
  type OfflineStore,
  type StoredScope,
  type WindowAnchor,
} from './offline_store'

type Page = PackedPage & { scope: Scope; part: Part; ver: number }
type Key = [Scope, Part, number]
interface History extends DBSchema {
  meta: { key: string; value: number }
  scopes: { key: Scope; value: StoredScope }
  pages: { key: Key; value: Page; indexes: { byEnd: Key } }
}

export const eraseOfflineStore = (owner: OfflineOwner) => deleteDB(offlineName(owner))

export async function automaticRoom() {
  try {
    const { quota, usage } = await navigator.storage.estimate()
    if (quota === undefined || usage === undefined) return 0
    if (usage >= quota * 0.9 || quota - usage < 500 * MIB) return 0
    return deviceLimit(quota)
  } catch {
    return 0
  }
}

export class StaleCopy extends Error {
  constructor() {
    super('This offline copy changed during the request')
  }
}

export function offlineName(owner: OfflineOwner) {
  const origin = new URL(owner.origin)
  if (
    !['http:', 'https:'].includes(origin.protocol) ||
    origin.origin !== owner.origin ||
    owner.shared !== false ||
    !owner.username ||
    owner.username.length > 256 ||
    !owner.instance ||
    owner.instance.length > 256
  )
    throw new Error('A signed-in personal account is required')
  return (
    'rchat-offline:' +
    JSON.stringify([
      origin.origin,
      owner.instance,
      owner.username,
      ...(owner.device ? [owner.device] : []),
    ])
  )
}

const LIMIT = Number.MAX_SAFE_INTEGER
const lower = (s: Scope) => [s, '', 0]
const upper = (s: Scope) => [s, '\uffff', LIMIT]
const rangeOf = (scope: Scope) => IDBKeyRange.bound(lower(scope), upper(scope))
const atMost = { pages: 2048, rows: 25_000, raw: 16 * MIB, packed: 16 * MIB }

function checkScope(scope: Scope) {
  if (!/^[cd]:[1-9]\d*$/.test(scope) || !idOk(Number(scope.slice(2))))
    throw new Error('Invalid offline scope')
}

function validatePage(page: Page, scope: Scope, ver: number) {
  if (
    page.scope !== scope ||
    page.ver !== ver ||
    !idOk(page.first) ||
    !idOk(page.last) ||
    page.first > page.last ||
    !(page.data instanceof Uint8Array)
  )
    throw new Error('Invalid offline page index')
}

async function inflate(page: Page) {
  const rows = await unpackPage(page)
  if (
    rows.some(
      m => scopeOf(m) !== page.scope || partOf(m) !== page.part || !lastingMessage(m) || m.e2ee
    )
  )
    throw new Error('Invalid offline messages')
  return rows
}

async function pack(scope: Scope, rows: Message[], ver: number) {
  const lists = new Map<Part, Message[]>()
  let raw = 0
  const encoder = new TextEncoder()
  for (const row of rows) {
    raw += encoder.encode(JSON.stringify(row)).byteLength
    if (raw > atMost.raw || rows.length > atMost.rows) throw new Error('Automatic copy too large')
    const part = partOf(row)
    const list = lists.get(part) ?? []
    list.push(row)
    lists.set(part, list)
  }
  const pages: Page[] = []
  let bytes = 0
  for (const [part, list] of lists) {
    for await (const page of packPages(list)) {
      bytes += page.data.length
      if (bytes > atMost.packed || pages.length >= atMost.pages)
        throw new Error('Automatic copy too large')
      pages.push({ ...page, scope, part, ver })
    }
  }
  return { pages, bytes }
}

type Prepared = { info: StoredScope; pages: Page[] }

async function prepare(
  scope: Scope,
  server: string | null,
  update: Change,
  ver: number,
  rows: Message[],
  info?: StoredScope
): Promise<Prepared | null> {
  checkScope(scope)
  if (scope.startsWith('c:') !== !!server || server === '') throw new Error('Wrong offline server')
  const before = info ?? emptyCopy(scope, 'auto')
  let next = applyUpdate({ ...before, rows }, update.event)
  if (next.state !== 'available' || !next.rows.length) return null
  const policy = ('retention' in update && update.retention) || DEFAULT_RETENTION
  const limit = server ? policy.channels : policy.dms
  if (!limit.count) return null
  if (
    next.rows.length > limit.count &&
    next.rows.filter(m => m.thread_root_id === null).length > limit.count
  )
    next = applyUpdate(next, { kind: 'trim', keep: limit.count })
  const { rows: all, ...record } = next
  const { pages, bytes } = await pack(scope, all, ver)
  const changed: StoredScope = {
    ...record,
    server,
    ver,
    bytes,
    lastOpened: 'opened' in update ? update.opened : (info?.lastOpened ?? 0),
    top: all.reduce((n, m) => n + Number(m.thread_root_id === null), 0),
    held: all.length,
    label: 'label' in update ? update.label : info?.label,
    sensitive: 'sensitive' in update ? update.sensitive : info?.sensitive,
    oldestAt: all.reduce((n, m) => Math.min(n, m.created_at), Number.MAX_SAFE_INTEGER),
    newestAt: all.reduce((n, m) => Math.max(n, m.created_at), 0),
  }
  return { info: changed, pages }
}

const versionKey = (scope: Scope) => 'version:' + scope

// An automatic copy has a bounded working set. Page versions and the scope's version
// advance together, including across deletion and re-creation of the same list.
export async function openOfflineStore(owner: OfflineOwner): Promise<OfflineStore> {
  owner.signal.throwIfAborted()
  const name = offlineName(owner)
  let closed = false
  const close = () => {
    if (closed) return
    closed = true
    owner.signal.removeEventListener('abort', close)
    db.close()
  }
  const assertOpen = () => {
    owner.signal.throwIfAborted()
    if (closed) throw new Error('Offline data is closed')
  }
  const db = await openDB<History>(name, 1, {
    upgrade(store) {
      store.createObjectStore('meta')
      store.createObjectStore('scopes', { keyPath: 'scope' })
      const pages = store.createObjectStore('pages', { keyPath: ['scope', 'part', 'first'] })
      pages.createIndex('byEnd', ['scope', 'part', 'last'])
    },
    blocking: close,
    terminated: close,
  })
  if (owner.signal.aborted) close()
  assertOpen()
  owner.signal.addEventListener('abort', close, { once: true })

  async function exclusive<T>(work: () => Promise<T>): Promise<T> {
    assertOpen()
    const locks = typeof navigator === 'undefined' ? undefined : navigator.locks
    return locks ? locks.request(name, { signal: owner.signal }, work) : work()
  }

  const read = async (scope: Scope) => {
    assertOpen()
    checkScope(scope)
    const tx = db.transaction(['meta', 'scopes', 'pages'])
    const [version, epoch, info] = await Promise.all([
      tx.objectStore('meta').get(versionKey(scope)),
      tx.objectStore('meta').get('cleared'),
      tx.objectStore('scopes').get(scope),
    ])
    const ver = version ?? epoch ?? 0
    if (info && (info.scope !== scope || info.ver !== ver || info.mode !== 'auto'))
      throw new Error('Invalid offline scope index')
    const pages: Page[] = []
    let bytes = 0
    let count = 0
    let cursor = await tx.objectStore('pages').openCursor(rangeOf(scope))
    while (cursor) {
      const page = cursor.value
      validatePage(page, scope, ver)
      bytes += page.data.length
      count += page.n
      if (pages.length >= atMost.pages || bytes > atMost.packed || count > atMost.rows)
        throw new Error('Invalid automatic copy size')
      pages.push(page)
      cursor = await cursor.continue()
    }
    await tx.done
    if ((info?.bytes ?? 0) !== bytes || (info?.held ?? 0) !== count)
      throw new Error('Incomplete automatic copy')
    const rows: Message[] = []
    let raw = 0
    const enc = new TextEncoder()
    for (const page of pages) {
      assertOpen()
      const part = await inflate(page)
      raw += enc.encode(JSON.stringify(part)).byteLength
      if (raw > atMost.raw + atMost.rows * 3) throw new Error('Automatic copy too large')
      rows.push(...part)
    }
    return { info, ver, rows }
  }

  // No compression or other external awaits inside this transaction. Commit the
  // descriptors, pages, accounting and compare-and-swap token together.
  async function commit(scope: Scope, expected: number, info: StoredScope | null, pages: Page[]) {
    assertOpen()
    const tx = db.transaction(['meta', 'scopes', 'pages'], 'readwrite', { durability: 'relaxed' })
    const stop = () => {
      try {
        tx.abort()
      } catch {
        /* already finished */
      }
    }
    owner.signal.addEventListener('abort', stop, { once: true })
    try {
      const meta = tx.objectStore('meta')
      const [version, epoch, counter] = await Promise.all([
        meta.get(versionKey(scope)),
        meta.get('cleared'),
        meta.get('counter'),
      ])
      if ((version ?? epoch ?? 0) !== expected) {
        await tx.done
        return false
      }
      assertOpen()
      const next = (counter ?? 0) + 1
      if (!idOk(next)) throw new Error('Invalid offline revision')
      const records = tx.objectStore('pages')
      const scopes = tx.objectStore('scopes')
      const jobs: Promise<unknown>[] = [
        records.delete(rangeOf(scope)),
        meta.put(next, versionKey(scope)),
        meta.put(next, 'counter'),
      ]
      if (info) {
        info.ver = next
        jobs.push(scopes.put(info))
      } else jobs.push(scopes.delete(scope))
      for (const page of pages) jobs.push(records.add({ ...page, ver: next }))
      await Promise.all([...jobs, tx.done])
      return true
    } catch (error) {
      stop()
      await tx.done.catch(() => {})
      throw error
    } finally {
      owner.signal.removeEventListener('abort', stop)
    }
  }

  const apply = async (scope: Scope, server: string | null, update: Change) => {
    for (let attempt = 0; attempt < 8; attempt++) {
      const { info, ver, rows } = await read(scope)
      if ('version' in update && update.version !== ver) throw new StaleCopy()
      if (info && info.server !== server) throw new StaleCopy()
      if (!info && !('opened' in update)) return null
      const prepared = await prepare(scope, server, update, ver, rows, info)
      const changed = prepared?.info ?? null
      if (await commit(scope, ver, changed, prepared?.pages ?? [])) return changed
    }
    throw new StaleCopy()
  }

  // Pack before opening the transaction. A concurrent write in another tab during
  // preparation invalidates the entire replacement, including the clear.
  async function replaceAll(prepared: Prepared[], expected?: number, check?: () => void) {
    assertOpen()
    const tx = db.transaction(['meta', 'scopes', 'pages'], 'readwrite', { durability: 'strict' })
    const stop = () => {
      try {
        tx.abort()
      } catch {
        /* already finished */
      }
    }
    owner.signal.addEventListener('abort', stop, { once: true })
    try {
      const meta = tx.objectStore('meta')
      const counter = (await meta.get('counter')) ?? 0
      if (expected !== undefined && expected !== counter) throw new StaleCopy()
      assertOpen()
      check?.()
      const ver = counter + 1
      if (!idOk(ver)) throw new Error('Invalid offline revision')
      const scopes = tx.objectStore('scopes')
      const pages = tx.objectStore('pages')
      const jobs: Promise<unknown>[] = [
        meta.clear(),
        meta.put(ver, 'counter'),
        meta.put(ver, 'cleared'),
        scopes.clear(),
        pages.clear(),
      ]
      for (const copy of prepared) {
        jobs.push(scopes.add(copy.info))
        for (const page of copy.pages) jobs.push(pages.add(page))
      }
      await Promise.all([...jobs, tx.done])
    } catch (error) {
      stop()
      await tx.done.catch(() => {})
      throw error
    } finally {
      owner.signal.removeEventListener('abort', stop)
    }
  }

  async function remove(scope: Scope, expected?: number) {
    checkScope(scope)
    for (let attempt = 0; attempt < 8; attempt++) {
      const ver = expected ?? (await revision(scope))
      if (await commit(scope, ver, null, [])) return
      if (expected !== undefined) throw new StaleCopy()
    }
    throw new StaleCopy()
  }

  async function revision(scope: Scope) {
    assertOpen()
    checkScope(scope)
    const tx = db.transaction('meta')
    const [version, epoch] = await Promise.all([
      tx.store.get(versionKey(scope)),
      tx.store.get('cleared'),
    ])
    await tx.done
    return version ?? epoch ?? 0
  }

  async function windowOf(scope: Scope, part: Part, anchor: WindowAnchor, limit = 50) {
    assertOpen()
    checkScope(scope)
    const place =
      'before' in anchor
        ? anchor.before
        : 'after' in anchor
          ? anchor.after
          : 'around' in anchor
            ? anchor.around
            : 1
    if (
      !idOk(limit) ||
      limit > 100 ||
      !idOk(place) ||
      (part !== scope && (!/^t:[1-9]\d*$/.test(part) || !idOk(Number(part.slice(2)))))
    )
      throw new Error('Invalid offline window')
    const tx = db.transaction(['scopes', 'pages'])
    const info = await tx.objectStore('scopes').get(scope)
    if (!info || info.state !== 'available' || info.scope !== scope || info.mode !== 'auto')
      return { rows: [], earlier: false, later: false, gaps: [] }
    const pages = tx.objectStore('pages')
    const collect = async (start: number, end: number, backwards: boolean) => {
      let cursor = backwards
        ? await pages.openCursor(IDBKeyRange.bound([scope, part, 0], [scope, part, end]), 'prev')
        : await pages
            .index('byEnd')
            .openCursor(IDBKeyRange.bound([scope, part, start], [scope, part, LIMIT]))
      const picked: Page[] = []
      let n = 0
      while (cursor && n <= limit) {
        const page = cursor.value
        validatePage(page, scope, info!.ver)
        if (page.part !== part || !idOk(page.n) || page.n > 500)
          throw new Error('Invalid offline page')
        picked.push(page)
        if (page.first >= start && page.last <= end) n += page.n
        if (picked.length > limit + 2) throw new Error('Invalid offline order')
        cursor = await cursor.continue()
      }
      return picked
    }
    const center = 'around' in anchor ? anchor.around : null
    const before = 'before' in anchor ? anchor.before - 1 : (center ?? LIMIT)
    const after = 'after' in anchor ? anchor.after + 1 : (center ?? 0)
    const [left, right] = await Promise.all([
      'after' in anchor ? [] : collect(0, Math.max(0, before), true),
      'before' in anchor || 'latest' in anchor ? [] : collect(Math.min(LIMIT, after), LIMIT, false),
    ])
    await tx.done
    const held = new Map<number, Message>()
    for (const page of [...left, ...right]) for (const m of await inflate(page)) held.set(m.id, m)
    assertOpen()
    const list = [...held.values()].sort((a, b) => a.id - b.id)
    const index = list.findIndex(m => m.id >= after)
    const pivot = index < 0 ? list.length : index
    const stop = list.findIndex(m => m.id > before)
    const end = stop < 0 ? list.length : stop
    const from =
      center !== null
        ? Math.max(0, Math.min(list.length - limit, pivot - Math.floor(limit / 2)))
        : 'after' in anchor
          ? pivot
          : Math.max(0, end - limit)
    const rows = list.slice(from, 'before' in anchor ? end : from + limit)
    return {
      rows,
      earlier: from > 0 || 'after' in anchor,
      later: from + rows.length < list.length || 'before' in anchor,
      gaps: rows.length ? gaps(info.spans, rows[0].id, rows[rows.length - 1].id) : [],
    }
  }

  const list = async (after?: Scope) => {
    assertOpen()
    const records = await db.getAll(
      'scopes',
      after ? IDBKeyRange.lowerBound(after, true) : undefined,
      SCOPE_PAGE_SIZE
    )
    assertOpen()
    return records
  }

  return {
    revision,
    async scope(scope) {
      assertOpen()
      checkScope(scope)
      const info = await db.get('scopes', scope)
      assertOpen()
      return info ?? null
    },
    async all(scope) {
      return (await read(scope)).rows
    },
    list,
    window: windowOf,
    apply: (scope, server, update) => exclusive(() => apply(scope, server, update)),
    replace: (copies, opened, retention, check) =>
      exclusive(async () => {
        const counter = (await db.get('meta', 'counter')) ?? 0
        const prepared: Prepared[] = []
        for (const { scope, server, label, sensitive, rows } of copies) {
          assertOpen()
          check()
          const next = await prepare(
            scope,
            server,
            {
              version: counter + 1,
              opened,
              label,
              sensitive,
              retention,
              // A backup cannot establish gap-free coverage or a live sync cursor.
              event: { kind: 'viewed', rows },
            },
            counter + 1,
            []
          )
          if (next) prepared.push(next)
        }
        if (!prepared.length)
          throw new Error('No saved text can be restored with these retention settings.')
        await replaceAll(prepared, counter, check)
      }),
    remove: scope => exclusive(() => remove(scope)),
    trim: (policy, now, deviceRoom) =>
      exclusive(async () => {
        const all = new Map<Scope, StoredScope>()
        for await (const row of allScopes(list)) all.set(row.scope, row)
        const inventory: ScopeState[] = [...all.values()].map(s => ({
          ...(s.server ? { kind: 'channel' as const, server: s.server } : { kind: 'dm' as const }),
          scope: s.scope,
          held: s.held,
          bytes: s.bytes,
          lastOpened: s.lastOpened,
          manual: false,
          top: s.top,
          lastActivity: s.newestAt,
          autoMedia: 0,
          behind: 0,
        }))
        const actions = plan(inventory, policy, now, { deviceRoom, noFetch: true }).actions
        for (const action of actions) {
          const info = all.get(action.scope as Scope)
          if (!info || info.mode !== 'auto') continue
          if (action.kind === 'release') await remove(info.scope, info.ver)
          if (action.kind === 'trim')
            await apply(info.scope, info.server, { event: { kind: 'trim', keep: action.keep } })
        }
      }),
    clear: () => exclusive(() => replaceAll([])),
    close,
  }
}
