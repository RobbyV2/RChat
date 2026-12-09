import { parseDmList, type DmListPrefs } from './dm_list'
import { defineSetting } from './settings'
import { anything, int, jsonOr, obj } from './schema'

export interface Folder {
  id: string
  name: string | null
  servers: string[]
  open: boolean
  // Lowercase #rrggbb; absent for the default color.
  color?: string
}

export type RailEntry = string | Folder

export type SelfPin = 'auto' | 'unpinned'

export interface Layout {
  v: 2
  servers: RailEntry[]
  dmOrder: number[]
  dmPinned: number[]
  dmSeen: number
  selfPin: SelfPin
  collapsed: Collapsed
  // The sort and filters below the pinned DMs; absent until chosen (see `dmListPrefs`).
  dmList?: DmListPrefs
  peerPinned?: string[]
  peerOrder?: string[]
}

// Collapsed category ids per server name.
export type Collapsed = Record<string, number[]>

export type RailItem<T> =
  | { kind: 'server'; key: string; server: T }
  | { kind: 'folder'; key: string; folder: Folder; servers: T[] }

export type DmZone = 'pinned' | 'recent'

export interface DmSections<T> {
  pinned: T[]
  recent: T[]
}

export const FOLDER_NAME_MAX = 50

export const COLLAPSED_MAX = 1000

export const COLLAPSED_PER_SERVER = 100

export const emptyLayout: Layout = {
  v: 2,
  servers: [],
  dmOrder: [],
  dmPinned: [],
  dmSeen: 0,
  selfPin: 'auto',
  collapsed: {},
}

export const layoutKey = (username: string | null) => `rchat_layout:${username ?? 'guest'}`

export const serverKey = (name: string) => `server:${name}`

export const folderKey = (id: string) => `folder:${id}`

const entryKey = (e: RailEntry) => (typeof e === 'string' ? serverKey(e) : folderKey(e.id))

const unique = <K>(list: K[]): K[] => [...new Set(list)]

const listOf = <K>(value: unknown, ok: (x: unknown) => x is K): K[] =>
  Array.isArray(value) ? unique(value.filter(ok)) : []

const isName = (x: unknown): x is string => typeof x === 'string' && x.length > 0

const isId = (x: unknown): x is number => Number.isSafeInteger(x) && (x as number) > 0

// A stored layout: each field is cleaned on its own, so one of another shape is its default.
const storedLayout = obj({
  v: int(),
  servers: anything,
  dmOrder: anything,
  dmPinned: anything,
  dmSeen: anything,
  selfPin: anything,
  collapsed: anything,
  dmList: anything,
  peerOrder: anything,
  peerPinned: anything,
})

export const cleanFolderName = (name: string) => name.trim().slice(0, FOLDER_NAME_MAX) || null

const HEX = /^#[0-9a-f]{6}$/i

export const cleanFolderColor = (color: unknown) =>
  typeof color === 'string' && HEX.test(color) ? color.toLowerCase() : null

const colored = (color: unknown): Pick<Folder, 'color'> => {
  const clean = cleanFolderColor(color)
  return clean === null ? {} : { color: clean }
}

const tidy = (entries: RailEntry[]): RailEntry[] => {
  const seen = new Set<string>()
  const ids = new Set<string>()
  const fresh = (n: string) => {
    if (seen.has(n)) return false
    seen.add(n)
    return true
  }
  const out: RailEntry[] = []
  for (const e of entries) {
    if (typeof e === 'string') {
      if (fresh(e)) out.push(e)
      continue
    }
    const servers = e.servers.filter(fresh)
    if (servers.length < 2 || ids.has(e.id)) out.push(...servers)
    else {
      ids.add(e.id)
      out.push(servers.length === e.servers.length ? e : { ...e, servers })
    }
  }
  return out
}

const folderOf = (x: unknown): RailEntry[] => {
  if (isName(x)) return [x]
  if (typeof x !== 'object' || x === null) return []
  const { id, name, servers, open, color } = x as Record<string, unknown>
  if (!isName(id)) return []
  return [
    {
      id,
      name: typeof name === 'string' ? cleanFolderName(name) : null,
      servers: listOf(servers, isName),
      open: open === true,
      ...colored(color),
    },
  ]
}

export const collapsedOf = (x: unknown): Collapsed => {
  if (typeof x !== 'object' || x === null || Array.isArray(x)) return {}
  let budget = COLLAPSED_MAX
  const out: [string, number[]][] = []
  for (const [name, ids] of Object.entries(x)) {
    if (budget <= 0) break
    if (!isName(name)) continue
    const list = listOf(ids, isId).slice(-Math.min(budget, COLLAPSED_PER_SERVER))
    if (!list.length) continue
    out.push([name, list])
    budget -= list.length
  }
  return Object.fromEntries(out)
}

export const collapsedCount = (c: Collapsed) =>
  Object.values(c).reduce((n, ids) => n + ids.length, 0)

const sameIds = (a: number[], b: number[]) =>
  a.length === b.length && a.every((id, i) => id === b[i])

const withCollapsed = (layout: Layout, server: string, ids: number[]): Layout => {
  const had = layout.collapsed[server] ?? []
  if (sameIds(had, ids)) return layout
  const rest = Object.entries(layout.collapsed).filter(([name]) => name !== server)
  return {
    ...layout,
    collapsed: Object.fromEntries(ids.length ? [...rest, [server, ids]] : rest),
  }
}

export const parseLayout = (raw: string | null): Layout => {
  const data = jsonOr(raw, storedLayout, null)
  if (!data) return emptyLayout
  const { v, servers, dmOrder, dmPinned, dmSeen, selfPin, collapsed, dmList } = data
  if (v !== 1 && v !== 2) return emptyLayout
  const list = parseDmList(dmList)
  const peerOrder = listOf(data.peerOrder, isName)
  const peerPinned = listOf(data.peerPinned, isName)
  return {
    v: 2,
    servers:
      v === 1
        ? listOf(servers, isName)
        : tidy(Array.isArray(servers) ? servers.flatMap(folderOf) : []),
    dmOrder: listOf(dmOrder, isId),
    dmPinned: listOf(dmPinned, isId),
    dmSeen: isId(dmSeen) ? dmSeen : 0,
    selfPin: selfPin === 'unpinned' ? 'unpinned' : 'auto',
    collapsed: collapsedOf(collapsed),
    ...(list ? { dmList: list } : {}),
    ...(peerOrder.length ? { peerOrder } : {}),
    ...(peerPinned.length ? { peerPinned } : {}),
  }
}

export const layoutSetting = defineSetting<Layout, [string | null]>({
  scope: 'account',
  key: layoutKey,
  decode: parseLayout,
  encode: layout => JSON.stringify(layout),
})

export const setCollapsed = (
  layout: Layout,
  server: string,
  ids: number[],
  on: boolean
): Layout => {
  const drop = new Set(ids)
  const rest = (layout.collapsed[server] ?? []).filter(id => !drop.has(id))
  return withCollapsed(layout, server, on ? [...rest, ...ids].slice(-COLLAPSED_PER_SERVER) : rest)
}

// Drops collapsed ids that are no longer categories of `server`.
export const keepCollapsed = (layout: Layout, server: string, known: number[]): Layout => {
  const had = layout.collapsed[server]
  if (!had) return layout
  const keep = new Set(known)
  return withCollapsed(
    layout,
    server,
    had.filter(id => keep.has(id))
  )
}

const rank = <K>(saved: K[]) => new Map(saved.map((k, i) => [k, i]))

export const layoutServers = (entries: RailEntry[]): string[] =>
  entries.flatMap(e => (typeof e === 'string' ? [e] : e.servers))

export const folderChildren = <T>(folder: Folder, byName: Map<string, T>): T[] =>
  folder.servers.flatMap(n => {
    const server = byName.get(n)
    return server === undefined ? [] : [server]
  })

export const railItems = <T>(
  items: T[],
  keyOf: (item: T) => string,
  entries: RailEntry[]
): RailItem<T>[] => {
  const byName = new Map(items.map(x => [keyOf(x), x]))
  const placed = new Set(layoutServers(entries))
  const saved = entries.flatMap((e): RailItem<T>[] => {
    if (typeof e === 'string') {
      const server = byName.get(e)
      return server === undefined ? [] : [{ kind: 'server', key: serverKey(e), server }]
    }
    const servers = folderChildren(e, byName)
    return servers.length === 0
      ? []
      : [{ kind: 'folder', key: folderKey(e.id), folder: e, servers }]
  })
  const fresh = items
    .filter(x => !placed.has(keyOf(x)))
    .map((server): RailItem<T> => ({ kind: 'server', key: serverKey(keyOf(server)), server }))
  return [...saved, ...fresh]
}

// The keys of the servers of a rail in the order it shows them, a folder's in its place.
export const railKeys = <T>(items: T[], keyOf: (item: T) => string, entries: RailEntry[]) =>
  railItems(items, keyOf, entries).flatMap(i =>
    i.kind === 'server' ? [keyOf(i.server)] : i.servers.map(keyOf)
  )

// The entries of a rail in the order it shows them, each the keys of the servers it holds.
export const railEntries = <T>(items: T[], keyOf: (item: T) => string, entries: RailEntry[]) =>
  railItems(items, keyOf, entries).map(i =>
    i.kind === 'server' ? [keyOf(i.server)] : i.servers.map(keyOf)
  )

export const railNames = (loaded: string[], entries: RailEntry[]): string[] =>
  railKeys(loaded, n => n, entries)

export const folderTitle = (name: string | null, servers: string[]) => {
  if (name) return name
  const shown: string[] = []
  let length = 0
  for (const full of servers) {
    const n = full.length > 32 ? `${full.slice(0, 31)}…` : full
    if (shown.length > 0 && length + n.length > 48) break
    shown.push(n)
    length += n.length + 2
  }
  const more = servers.length - shown.length
  return more > 0 ? `${shown.join(', ')} and ${more} more` : shown.join(', ')
}

export const dmSections = <T extends { id: number; is_self?: boolean }>(
  dms: T[],
  layout: Layout
): DmSections<T> => {
  const byId = new Map(dms.map(d => [d.id, d]))
  const pinned = layout.dmPinned.flatMap(id => byId.get(id) ?? [])
  const pinnedIds = new Set(layout.dmPinned)
  const rest = dms.filter(d => !pinnedIds.has(d.id))
  if (layout.dmSeen === 0)
    return { pinned, recent: [...rest.filter(d => d.is_self), ...rest.filter(d => !d.is_self)] }
  const at = rank(layout.dmOrder)
  const fresh = rest.filter(d => !at.has(d.id) && d.id > layout.dmSeen).sort((a, b) => b.id - a.id)
  const known = rest.filter(d => at.has(d.id))
  known.sort((a, b) => (at.get(a.id) ?? 0) - (at.get(b.id) ?? 0))
  const older = rest.filter(d => !at.has(d.id) && d.id <= layout.dmSeen)
  return { pinned, recent: [...fresh, ...known, ...older] }
}

export const mergeOrder = <K>(saved: K[], shown: K[]): K[] => {
  const visible = new Set(shown)
  const at = rank(saved)
  const out: K[] = []
  let next = 0
  const flush = (to: number) => {
    for (; next < to; next++) if (!visible.has(saved[next])) out.push(saved[next])
  }
  for (const k of shown) {
    const i = at.get(k)
    if (i !== undefined && i >= next) {
      flush(i)
      next = i + 1
    }
    out.push(k)
  }
  flush(saved.length)
  return out
}

export const moveAmong = <K>(full: K[], shown: K[], key: K, index: number): K[] => {
  const rest = shown.filter(k => k !== key)
  const base = full.filter(k => k !== key)
  const anchor = rest[Math.max(0, index)]
  const last = rest[rest.length - 1]
  const at =
    anchor !== undefined
      ? base.indexOf(anchor)
      : last === undefined
        ? base.length
        : base.indexOf(last) + 1
  const pos = at < 0 ? base.length : at
  return [...base.slice(0, pos), key, ...base.slice(pos)]
}

// `order`: every unpinned DM in the custom order, when `shown.recent` is filtered or unread first.
export const placeDm = (
  layout: Layout,
  shown: DmSections<number>,
  id: number,
  zone: DmZone,
  index: number,
  maxId: number,
  order: number[] = shown.recent
): Layout =>
  zone === 'pinned'
    ? {
        ...layout,
        dmPinned: moveAmong(mergeOrder(layout.dmPinned, shown.pinned), shown.pinned, id, index),
      }
    : {
        ...layout,
        dmPinned: layout.dmPinned.filter(x => x !== id),
        dmOrder: moveAmong(mergeOrder(layout.dmOrder, order), shown.recent, id, index),
        dmSeen: Math.max(layout.dmSeen, maxId, id),
      }

export const pinDm = (layout: Layout, id: number): Layout => ({
  ...layout,
  dmPinned: [...layout.dmPinned.filter(x => x !== id), id],
})

export const unpinDm = (layout: Layout, id: number): Layout => ({
  ...layout,
  dmPinned: layout.dmPinned.filter(x => x !== id),
  dmOrder: layout.dmSeen === 0 ? layout.dmOrder : [id, ...layout.dmOrder.filter(x => x !== id)],
})

export const autoPinSelf = (layout: Layout, selfId: number | undefined): Layout =>
  layout.selfPin === 'auto' && selfId !== undefined && !layout.dmPinned.includes(selfId)
    ? { ...layout, dmPinned: [selfId, ...layout.dmPinned] }
    : layout

export const noteSelfPin = (layout: Layout, selfId: number | undefined, id: number): Layout => {
  if (selfId === undefined || id !== selfId) return layout
  const selfPin: SelfPin = layout.dmPinned.includes(id) ? 'auto' : 'unpinned'
  return selfPin === layout.selfPin ? layout : { ...layout, selfPin }
}

const materialize = (entries: RailEntry[], loaded: string[]): RailEntry[] => {
  const placed = new Set(layoutServers(entries))
  return [...entries, ...loaded.filter(n => !placed.has(n))]
}

const without = (entries: RailEntry[], key: string): RailEntry[] =>
  entries.flatMap(e => {
    if (entryKey(e) === key) return []
    if (typeof e === 'string' || !e.servers.some(n => serverKey(n) === key)) return [e]
    return [{ ...e, servers: e.servers.filter(n => serverKey(n) !== key) }]
  })

const findFolder = (entries: RailEntry[], id: string) =>
  entries.find((e): e is Folder => typeof e !== 'string' && e.id === id)

const withFolder = (entries: RailEntry[], id: string, edit: (f: Folder) => RailEntry[]) =>
  tidy(entries.flatMap(e => (typeof e !== 'string' && e.id === id ? edit(e) : [e])))

const placeTop = (layout: Layout, loaded: string[], entry: RailEntry, index: number): Layout => {
  const key = entryKey(entry)
  const base = without(materialize(layout.servers, loaded), key)
  const byKey = new Map(base.map(e => [entryKey(e), e]))
  byKey.set(key, entry)
  const shown = railItems(loaded, n => n, layout.servers).map(i => i.key)
  const order = moveAmong(base.map(entryKey), shown, key, index)
  return { ...layout, servers: tidy(order.flatMap(k => byKey.get(k) ?? [])) }
}

export const moveServer = (layout: Layout, loaded: string[], name: string, index: number) =>
  placeTop(layout, loaded, name, index)

export const moveFolder = (layout: Layout, loaded: string[], id: string, index: number) => {
  const folder = findFolder(layout.servers, id)
  return folder ? placeTop(layout, loaded, folder, index) : layout
}

export const moveIntoFolder = (
  layout: Layout,
  loaded: string[],
  name: string,
  id: string,
  index: number
): Layout => {
  const folder = findFolder(layout.servers, id)
  if (!folder) return layout
  const have = new Set(loaded)
  const shown = folder.servers.filter(n => have.has(n))
  const servers = moveAmong(folder.servers, shown, name, index)
  const base = without(materialize(layout.servers, loaded), serverKey(name))
  return { ...layout, servers: withFolder(base, id, f => [{ ...f, servers }]) }
}

export const addToFolder = (layout: Layout, loaded: string[], name: string, id: string) => {
  const folder = findFolder(layout.servers, id)
  if (!folder || folder.servers.includes(name)) return layout
  const base = without(materialize(layout.servers, loaded), serverKey(name))
  return {
    ...layout,
    servers: withFolder(base, id, f => [{ ...f, servers: [...f.servers, name] }]),
  }
}

export const mergeServers = (
  layout: Layout,
  loaded: string[],
  name: string,
  target: string,
  id: string
): Layout => {
  const base = without(materialize(layout.servers, loaded), serverKey(name))
  if (name === target || !base.includes(target)) return layout
  const folder: Folder = { id, name: null, servers: [target, name], open: false }
  return { ...layout, servers: tidy(base.map(e => (e === target ? folder : e))) }
}

export const newFolderId = (entries: RailEntry[], random = Math.random) => {
  const taken = new Set(entries.flatMap(e => (typeof e === 'string' ? [] : [e.id])))
  for (;;) {
    const id = random().toString(36).slice(2, 10)
    if (id && !taken.has(id)) return id
  }
}

const editFolder = (layout: Layout, id: string, edit: (f: Folder) => RailEntry[]): Layout =>
  findFolder(layout.servers, id)
    ? { ...layout, servers: withFolder(layout.servers, id, edit) }
    : layout

export const toggleFolder = (layout: Layout, id: string) =>
  editFolder(layout, id, f => [{ ...f, open: !f.open }])

export const renameFolder = (layout: Layout, id: string, name: string) =>
  editFolder(layout, id, f => [{ ...f, name: cleanFolderName(name) }])

export const setFolderColor = (layout: Layout, id: string, color: string | null): Layout => {
  const next = cleanFolderColor(color)
  const folder = findFolder(layout.servers, id)
  if (!folder || (folder.color ?? null) === next) return layout
  const { color: _old, ...rest } = folder
  return editFolder(layout, id, () => [{ ...rest, ...colored(next) }])
}

export const ungroupFolder = (layout: Layout, id: string) => editFolder(layout, id, f => f.servers)

export const renameServer = (layout: Layout, from: string, to: string): Layout => {
  const ids = layout.collapsed[from]
  if (ids) layout = withCollapsed(withCollapsed(layout, from, []), to, ids)
  if (!layoutServers(layout.servers).includes(from)) return layout
  const swap = (n: string) => (n === from ? to : n)
  return {
    ...layout,
    servers: tidy(
      layout.servers.map(e =>
        typeof e === 'string' ? swap(e) : { ...e, servers: e.servers.map(swap) }
      )
    ),
  }
}

export const forgetServer = (layout: Layout, name: string): Layout => {
  const next = withCollapsed(layout, name, [])
  return layoutServers(next.servers).includes(name)
    ? { ...next, servers: tidy(without(next.servers, serverKey(name))) }
    : next
}

const keepOnly = (entries: RailEntry[], keep: Set<string>) =>
  tidy(
    entries.flatMap((e): RailEntry[] =>
      typeof e === 'string'
        ? keep.has(e)
          ? [e]
          : []
        : [{ ...e, servers: e.servers.filter(n => keep.has(n)) }]
    )
  )

export const pruneLayout = (
  layout: Layout,
  servers: string[] | null,
  dms: number[] | null
): Layout => {
  const keepServers = servers ? new Set(servers) : null
  const keepDms = dms ? new Set(dms) : null
  const gone = keepServers !== null && layoutServers(layout.servers).some(n => !keepServers.has(n))
  const folded = Object.keys(layout.collapsed).filter(n => keepServers && !keepServers.has(n))
  const next: Layout = {
    ...layout,
    servers: gone ? keepOnly(layout.servers, keepServers) : layout.servers,
    dmOrder: keepDms ? layout.dmOrder.filter(id => keepDms.has(id)) : layout.dmOrder,
    dmPinned: keepDms ? layout.dmPinned.filter(id => keepDms.has(id)) : layout.dmPinned,
    collapsed: folded.length
      ? Object.fromEntries(Object.entries(layout.collapsed).filter(([n]) => !folded.includes(n)))
      : layout.collapsed,
  }
  const same =
    !gone &&
    !folded.length &&
    next.dmOrder.length === layout.dmOrder.length &&
    next.dmPinned.length === layout.dmPinned.length
  return same ? layout : next
}

export const bootDms = (layout: Layout, cap: number) => [
  ...new Set([...layout.dmPinned, ...layout.dmOrder.slice(0, cap)]),
]

export const knownDms = (layout: Layout, loaded: number[], asked: number[]) => {
  const ask = new Set(asked)
  return [...loaded, ...layout.dmOrder.filter(id => !ask.has(id))]
}
