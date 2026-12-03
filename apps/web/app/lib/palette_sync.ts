// Keeps the palette index in step with the app: indexes messages and members as the client loads
// them, drops what the viewer loses access to (left, kicked or banned from a server, a channel
// hidden or deleted, deleted messages, blocked people), saves it on this device in "Full" mode and
// backfills recent history there in the background, within the size cap.
//
// Sources: an account's channels and DMs and each of its P2P identities are one source each
// (`place/index_source.ts`). The instance's is always listed; an identity lists its own with
// `registerIndexSource` while its index runs, and feeds its own documents.

import { ask, sendTo } from './asks'
import { create } from 'zustand'
import { channelTarget } from './viewing'
import { client } from './client/client'
import type { AccountSession } from './client/session'
import { accountBoundStore } from './client/react'
import { blobs } from './platform'
import { replaceSpoilers } from './spoilers'
import { nameWithUsername } from './display_name'
import type { IndexMode } from './palette'
import {
  FULL_MAX_BYTES,
  LOADED_MAX_BYTES,
  PaletteIndex,
  memberBucket,
  memberDocId,
  messageDocId,
  type IndexDoc,
} from './palette_index'
import type { RChatState } from './store_types'
import { isUnsupported } from './place/feature'
import { hostedSwitches } from './place/features'
import { featureOf, type Holder } from './place/holder'
import { indexSource as holderSource } from './place/index_source'
import type { ServerDetail, Member, Message, UserRef, WsEvent } from './types'
import { sleep, type Cancel } from './clock'
import { statusOf } from './api_errors'
import { sealedSearchText } from './e2ee/search'

export interface IndexSource {
  id: string
  // Whether a document of this source may be shown now.
  visible: (doc: IndexDoc, s: RChatState) => boolean
  // Opens the place a document points to.
  open: (doc: IndexDoc) => void
  // Where a message document is, for its result row.
  place: (doc: IndexDoc, s: RChatState) => string
}

export type IndexState = 'idle' | 'loading' | 'backfilling' | 'error'

export interface IndexStatus {
  mode: IndexMode
  bytes: number
  docs: number
  messages: number
  state: IndexState
  // Backfill progress: conversations done of all.
  done: number
  total: number
  error: string | null
}

const IDLE: IndexStatus = {
  mode: 'off',
  bytes: 0,
  docs: 0,
  messages: 0,
  state: 'idle',
  done: 0,
  total: 0,
  error: null,
}

// Guests have no account to keep an index for: memory only.
export const effectiveMode = (wanted: IndexMode, guest: boolean): IndexMode =>
  guest && wanted === 'full' ? 'loaded' : wanted

// `server` is the message's server (null in DMs); a channel message without one is not indexed.
export const messageDoc = (
  s: RChatState,
  key: string,
  m: Message,
  server: string | null
): IndexDoc | null => {
  if ((m.kind !== 'user' && m.kind !== 'poll') || m.id <= 0) return null
  const sealed = m.e2ee ? sealedSearchText(s, m) : m.content
  if (sealed === null) return null
  // Spoiler text is never indexed, so a search can't confirm what a spoiler hides.
  const text = replaceSpoilers(sealed, () => '\u2588\u2588\u2588').trim()
  if (!text || Object.hasOwn(s.blocked, m.author.username)) return null
  if (m.dm_id === null && !server) return null
  return {
    id: messageDocId(m.id),
    kind: 'message',
    bucket: key,
    source: 'instance',
    server: m.dm_id === null ? server : null,
    channel: m.channel_id,
    dm: m.dm_id,
    thread: m.thread_root_id,
    msg: m.id,
    author: m.author.username,
    name: nameWithUsername(m.author),
    text,
    at: m.created_at,
    ...(m.e2ee ? { memory: true as const } : {}),
  }
}

export const memberDoc = (server: string, u: UserRef): IndexDoc => ({
  id: memberDocId(server, u.username),
  kind: 'member',
  bucket: memberBucket(server),
  source: 'instance',
  server,
  channel: null,
  dm: null,
  thread: null,
  msg: null,
  author: u.username,
  name: u.display_name,
  text: '',
  at: 0,
})

export function createPaletteIndexer(acct: AccountSession) {
  const { conn: home, store } = acct
  const { tapWs } = store
  const { canView } = acct.viewing
  const { loadPalettePrefs, usePaletteUi } = acct.palettePrefs
  // The sources whose documents are listed now, each with what listed it.
  const sources = new Map<string, { source: IndexSource; by: object }>()

  // Lists the documents of `holder` while its index runs; the returned function ends that.
  const registerIndexSource = (holder: Holder) => {
    const source = featureOf(holderSource, holder)
    if (isUnsupported(source)) return () => {}
    const by = {}
    sources.set(source.id, { source, by })
    return () => {
      if (sources.get(source.id)?.by === by) sources.delete(source.id)
    }
  }

  const sourceOf = (id: string) => sources.get(id)?.source

  // Lets other sources add and drop their documents.
  const indexDocs = (docs: IndexDoc[]) => {
    if (index && docs.length) {
      index.add(docs)
      changed()
    }
  }

  const dropIndexBucket = (bucket: string) => {
    if (!index) return
    index.dropBucket(bucket)
    changed()
  }

  const dropIndexWhere = (pred: (d: IndexDoc) => boolean) => {
    if (index?.dropWhere(pred)) changed()
  }

  const dropIndexIn = (bucket: string, pred: (d: IndexDoc) => boolean) => {
    if (index?.dropIn(bucket, pred)) changed()
  }

  const useIndexStatus = create<IndexStatus>(() => ({ ...IDLE }))

  let index: PaletteIndex | null = null
  let owner: string | null = null
  // Who the index belongs to, with the instance (`home.scoped`), and where its device copy lives;
  // both are taken when the owner is set, so a later instance switch can't move them.
  let ownerId: string | null = null
  let ownerPrefix: string | null = null
  let mode: IndexMode = 'off'
  let gen = 0
  // Bumped when the device copy is removed (Off, Loaded only, Clear index, logout, account switch).
  // A save started before that writes nothing more, inside each IndexedDB transaction too.
  let epoch = 0
  // The save in progress, and device removals waiting for it.
  let saving: Promise<void> = Promise.resolve()
  let wiping: Promise<void> = Promise.resolve()
  // The message arrays and member lists already indexed, by key.
  let seenMessages = new Map<string, Message[]>()
  let seenMembers = new Map<string, unknown>()
  // Channel ids of servers that are not loaded in the store, checked with the server.
  const verified = new Map<string, Pick<ServerDetail, 'features' | 'channels'>>()
  let saveTimer: Cancel | null = null

  const paletteIndex = () => index

  const idOf = (who: string | null) => (who === null ? null : home.scoped(who))

  const prefix = (who: string) => `palette:${home.scoped(who)}:`

  const report = (patch: Partial<IndexStatus> = {}) =>
    useIndexStatus.setState(s => ({
      ...s,
      mode,
      bytes: index?.bytes ?? 0,
      docs: index?.count ?? 0,
      messages: index?.messageCount ?? 0,
      ...patch,
    }))

  const scheduleSave = () => {
    if (mode !== 'full' || !owner || saveTimer) return
    saveTimer = acct.time.after(1500, () => {
      saveTimer = null
      void flush()
    })
  }

  const flush = () => {
    if (mode !== 'full' || !index || !ownerPrefix) return saving
    const ix = index
    const at = ownerPrefix
    const e = epoch
    const live = () => e === epoch
    saving = saving.then(async () => {
      if (!live()) return
      try {
        await ix.save(blobs(), at, live)
      } catch {
        if (live()) report({ error: "Couldn't save the index on this device." })
      }
    })
    return saving
  }

  // Removes a device copy once the save in progress has stopped; saves started earlier write
  // nothing more.
  const wipeDevice = (at: string) => {
    epoch += 1
    wiping = Promise.all([wiping, saving])
      .then(() => blobs().clear(at))
      .catch(() => {})
    return wiping
  }

  const changed = () => {
    report()
    scheduleSave()
  }

  // --- documents -------------------------------------------------------------------------------

  // Channel id to server name, over loaded servers and checked ones.
  const channelServers = (s: RChatState) => {
    const out = new Map<number, string>()
    for (const [server, detail] of verified) for (const c of detail.channels) out.set(c.id, server)
    for (const [server, d] of Object.entries(s.servers))
      for (const c of d.channels) out.set(c.id, server)
    return out
  }

  const channelIds = (s: RChatState, server: string): Set<number> | null => {
    const d = s.servers[server] ?? verified.get(server)
    return d ? new Set(d.channels.map(c => c.id)) : null
  }

  const dmBlocked = (s: RChatState, dmId: number) => {
    const dm = s.dms.find(d => d.id === dmId)
    return dm !== undefined && Object.hasOwn(s.blocked, dm.other.username)
  }

  // Whether a document of the instance may be shown now: its server is known and still has its
  // channel, or it is a DM with someone not blocked.
  const instanceVisible = (d: IndexDoc, s: RChatState): boolean => {
    if (Object.hasOwn(s.blocked, d.author)) return false
    if (d.kind === 'member') return d.server !== null && channelIds(s, d.server) !== null
    if (d.dm !== null)
      return (
        hostedSwitches(s, null).part('message_search') !== null &&
        !dmBlocked(s, d.dm) &&
        (!d.memory || s.e2ee.prefs.search)
      )
    if (d.server === null || d.channel === null) return false
    const detail = s.servers[d.server] ?? verified.get(d.server)
    if (!hostedSwitches(s, d.server, d.channel, detail).part('message_search')) return false
    const channel = detail?.channels.find(c => c.id === d.channel)
    return (
      !!channel &&
      !!canView(channelTarget(s.me?.username ?? null, 'instance', d.server, channel, home))
    )
  }

  // The instance's own documents: the messages of its servers and DMs, and its members.
  const instanceSource: IndexSource = {
    id: 'instance',
    visible: instanceVisible,
    open: d => {
      if (d.msg !== null) void store.getState().openMessage(d.msg)
    },
    place: (d, s) => {
      if (d.dm !== null) return 'Direct message'
      if (d.server === null || d.channel === null) return ''
      const name = s.servers[d.server]?.channels.find(c => c.id === d.channel)?.name
      return `#${name ?? 'channel'}${d.thread !== null ? ' thread' : ''}`
    },
  }
  sources.set(instanceSource.id, { source: instanceSource, by: instanceSource })

  // Whether a document may be shown now, by the rules of where it comes from.
  const docVisible = (s: RChatState, d: IndexDoc): boolean =>
    sourceOf(d.source)?.visible(d, s) ?? false

  // --- following the store ---------------------------------------------------------------------

  // Documents for messages the viewer can see: DMs, and channels still listed for them.
  const docsFor = (
    s: RChatState,
    key: string,
    list: readonly Message[],
    map: Map<number, string>
  ) =>
    list.flatMap(m => {
      const server = m.channel_id === null ? null : (map.get(m.channel_id) ?? null)
      if (m.dm_id === null && server === null) return []
      return messageDoc(s, key, m, server) ?? []
    })

  const msgIds = (list: readonly Message[]) => list.flatMap(m => (m.id > 0 ? [m.id] : []))

  // A loaded list is a run of consecutive messages: within its id range, what it no longer has
  // (deleted while away, edited to nothing) goes too.
  const indexMessages = (s: RChatState) => {
    if (!index) return 0
    let n = 0
    let map: Map<number, string> | null = null
    for (const [key, list] of Object.entries(s.messages)) {
      if (seenMessages.get(key) === list) continue
      seenMessages.set(key, list)
      map ??= channelServers(s)
      n += index.reconcile(key, docsFor(s, key, list, map), msgIds(list))
    }
    return n
  }

  // Encrypted messages: what stopped showing (expired, keys forgotten) leaves, wherever it was
  // listed; conversations whose messages opened or took an edit are indexed again; search turned
  // off here drops every opened text.
  const sealedChanges = (s: RChatState, prev: RChatState) => {
    if (!index) return 0
    const now = s.e2ee.shown
    const before = prev.e2ee.shown
    if (!s.e2ee.prefs.search) {
      if (!prev.e2ee.prefs.search) return 0
      return index.dropWhere(d => d.memory === true)
    }
    if (!prev.e2ee.prefs.search) {
      forgetSeen(k => k[0] !== 'c')
      return 1
    }
    if (now === before && s.e2ee.notes === prev.e2ee.notes) return 0
    let n = 0
    const opened = new Set<number>()
    for (const [id, is] of Object.entries(s.e2ee.notes))
      if (prev.e2ee.notes[Number(id)] !== is) opened.add(Number(id))
    for (const [id, was] of Object.entries(before)) {
      const is = now[Number(id)]
      if (is === was) continue
      if (was.kind === 'ok' && is?.kind !== 'ok') {
        index.remove([messageDocId(Number(id))])
        n += 1
      }
    }
    for (const [id, is] of Object.entries(now))
      if (before[Number(id)] !== is) opened.add(Number(id))
    if (opened.size)
      for (const [key, list] of Object.entries(s.messages))
        if (key[0] !== 'c' && list.some(m => opened.has(m.id))) seenMessages.delete(key)
    return n
  }

  const indexMembers = (s: RChatState) => {
    if (!index) return 0
    let n = 0
    const servers = new Set([...Object.keys(s.members), ...Object.keys(s.memberInfo)])
    for (const server of servers) {
      const list = s.members[server]?.list
      const info = s.memberInfo[server]
      const key = `${server}`
      const mark = [list, info]
      const seen = seenMembers.get(key) as unknown[] | undefined
      if (seen && seen[0] === list && seen[1] === info) continue
      seenMembers.set(key, mark)
      if (channelIds(s, server) === null) continue
      const users: UserRef[] = [
        ...(list ?? []),
        ...Object.values(info ?? {}).filter((m): m is Member => m !== null),
      ]
      n += index.add(users.map(u => memberDoc(server, u)))
    }
    return n
  }

  const dropServer = (server: string) => {
    verified.delete(server)
    return index?.dropWhere(d => d.server === server) ?? 0
  }

  const dropChannel = (server: string | null, id: number) =>
    index?.dropWhere(d => d.channel === id && (server === null || d.server === server)) ?? 0

  const forgetSeen = (pred: (key: string) => boolean) => {
    for (const key of [...seenMessages.keys()]) if (pred(key)) seenMessages.delete(key)
  }

  const memberServers = (s: RChatState) =>
    new Set([...(s.me?.servers.map(x => x.name) ?? []), ...s.guestServers])

  const onState = (s: RChatState, prev: RChatState) => {
    const who = s.me?.username ?? (s.guest ? 'guest' : null)
    if (idOf(who) !== ownerId) {
      switchOwner(who, s.guest)
      return
    }
    if (!index) return
    let n = 0
    // Servers left, kicked or banned from, or deleted.
    if (prev.me && s.me && prev.me.servers !== s.me.servers && !s.me.servers_more) {
      const now = memberServers(s)
      for (const x of prev.me.servers) if (!now.has(x.name)) n += dropServer(x.name)
    }
    // Channels hidden or deleted.
    if (prev.servers !== s.servers)
      for (const [name, d] of Object.entries(prev.servers)) {
        const next = s.servers[name]
        if (!next) {
          if (!memberServers(s).has(name)) n += dropServer(name)
          continue
        }
        if (next.channels === d.channels) continue
        const ids = new Set(next.channels.map(c => c.id))
        for (const c of d.channels)
          if (!ids.has(c.id)) {
            n += dropChannel(name, c.id)
            forgetSeen(k => k === `c${c.id}`)
          }
      }
    // Newly blocked people: their messages and the DM with them.
    if (prev.blocked !== s.blocked)
      for (const u of Object.keys(s.blocked))
        if (!Object.hasOwn(prev.blocked, u)) {
          const dmIds = new Set(s.dms.filter(d => d.other.username === u).map(d => d.id))
          n += index.dropWhere(d => d.author === u || (d.dm !== null && dmIds.has(d.dm)))
        }
    if (prev.blocked !== s.blocked)
      for (const u of Object.keys(prev.blocked))
        if (!Object.hasOwn(s.blocked, u)) seenMessages = new Map()
    n += sealedChanges(s, prev)
    n += indexMessages(s)
    if (prev.members !== s.members || prev.memberInfo !== s.memberInfo) n += indexMembers(s)
    if (n) changed()
  }

  const onEvent = (ev: WsEvent) => {
    if (!index) return
    const me = store.getState().me?.username
    let n = 0
    switch (ev.type) {
      case 'message_updated': {
        // The new text replaces the old one, also for conversations that are not loaded. A stub
        // carries no text: the old one goes, and the loaded list adds the new one when it reloads.
        if (!ev.message) {
          index.remove([messageDocId(ev.id)])
          n = 1
          break
        }
        const before = index.get(messageDocId(ev.message.id))
        if (!before) return
        const s = store.getState()
        const server =
          ev.message.channel_id === null
            ? null
            : (channelServers(s).get(ev.message.channel_id) ?? before.server)
        const next = messageDoc(s, before.bucket, ev.message, server)
        if (next) index.add([next])
        else index.remove([before.id])
        n = 1
        break
      }
      case 'message_deleted':
        index.remove([messageDocId(ev.id)])
        index.dropBucket(`t${ev.id}`)
        n = 1
        break
      case 'messages_deleted':
        index.remove(ev.ids.map(messageDocId))
        for (const id of ev.ids) index.dropBucket(`t${id}`)
        n = 1
        break
      case 'channel_deleted':
        n = dropChannel(ev.server, ev.channel_id) + 1
        break
      case 'channel_perms_changed':
      case 'channels_perms_changed': {
        // What may be read there can shrink (history included): start the channels over.
        const ids = ev.type === 'channel_perms_changed' ? [ev.channel_id] : ev.channel_ids
        n = ids.reduce((sum, id) => sum + dropChannel(ev.server, id), 0) + 1
        forgetSeen(k => ids.some(id => k === `c${id}`) || k.startsWith('t'))
        if (!store.getState().servers[ev.server] && verified.has(ev.server))
          void verifyServer(ev.server, gen)
        break
      }
      case 'server_updated': {
        const prior = verified.get(ev.server.name)
        if (prior) verified.set(ev.server.name, { ...prior, features: ev.server.features ?? [] })
        n = 1
        break
      }
      case 'channel_updated': {
        const prior = verified.get(ev.server)
        if (prior)
          verified.set(ev.server, {
            ...prior,
            channels: prior.channels.map(c => (c.id === ev.channel.id ? ev.channel : c)),
          })
        n = 1
        break
      }
      case 'server_deleted':
        n = dropServer(ev.name) + 1
        break
      case 'roles_changed':
      case 'admin_changed':
      case 'member_roles_changed':
        // Roles can hide channels: servers that are only checked, not loaded, are checked again.
        if (ev.type !== 'roles_changed' && ev.username !== me) return
        if (!store.getState().servers[ev.server] && verified.has(ev.server))
          void verifyServer(ev.server, gen)
        return
      case 'member_left':
      case 'member_kicked':
      case 'server_banned':
        if (ev.username === me) n = dropServer(ev.server) + 1
        break
      default:
        return
    }
    if (n) changed()
  }

  // --- lifecycle -------------------------------------------------------------------------------

  const verifyServer = async (server: string, g: number) => {
    try {
      const d = await sendTo(acct, ask.getServer(server))
      if (g !== gen || !index) return
      const ids = new Set(d.channels.map(c => c.id))
      verified.set(server, { channels: d.channels, features: d.features ?? [] })
      index.dropWhere(x => x.server === server && x.channel !== null && !ids.has(x.channel))
    } catch (e) {
      if (g !== gen || !index) return
      if (statusOf(e) === 404 || statusOf(e) === 403) dropServer(server)
    }
    changed()
  }

  // Checks every server the stored index names: gone ones are dropped, the rest remember which
  // channels can still be seen.
  const reconcile = async (g: number) => {
    if (!index) return
    const s = store.getState()
    for (const [name, d] of Object.entries(s.servers)) {
      const ids = new Set(d.channels.map(c => c.id))
      index.dropWhere(x => x.server === name && x.channel !== null && !ids.has(x.channel))
    }
    for (const server of index.servers()) {
      if (g !== gen) return
      if (store.getState().servers[server]) continue
      await verifyServer(server, g)
    }
  }

  const REFILL_MS = 12 * 3_600_000
  const BACKFILL_GAP_MS = 400

  const wait = (ms: number) => sleep(acct.time, ms)

  // Recent history of every text channel and DM, newest page only, while there is room.
  const backfill = async (g: number) => {
    const live = () => g === gen && mode === 'full' && index !== null
    const s = store.getState()
    if (!s.me || s.guest) return
    const servers = s.me.servers.map(x => x.name)
    const jobs: { bucket: string; load: () => Promise<Message[]> }[] = []
    for (const server of servers) {
      if (!live()) return
      let channels = s.servers[server]?.channels
      if (!channels) {
        try {
          const detail = await sendTo(acct, ask.getServer(server))
          channels = detail.channels
          if (!live()) return
          verified.set(server, { channels, features: detail.features ?? [] })
        } catch {
          continue
        }
        await wait(BACKFILL_GAP_MS)
      }
      if (!live()) return
      for (const c of channels)
        if (c.kind === 'text')
          jobs.push({
            bucket: `c${c.id}`,
            load: async () => {
              const st = store.getState()
              const channel = st.servers[server]
                ? st.servers[server].channels.find(x => x.id === c.id)
                : verified.get(server)?.channels.find(row => row.id === c.id)
              if (
                !channel ||
                !canView(channelTarget(st.me?.username ?? null, 'instance', server, channel, home))
              )
                throw new Error('Channel is hidden')
              return sendTo(acct, ask.channelMessages(c.id))
            },
          })
    }
    if (!live()) return
    for (const dm of s.dms)
      if (!dm.closed && !Object.hasOwn(s.blocked, dm.other.username))
        jobs.push({ bucket: `d${dm.id}`, load: () => sendTo(acct, ask.dmMessages(dm.id)) })
    const now = acct.time.now()
    const todo = jobs.filter(j => !index || now - (index.filled[j.bucket] ?? 0) > REFILL_MS)
    report({ state: 'backfilling', done: 0, total: todo.length })
    let done = 0
    for (const job of todo) {
      if (!live() || !index) return
      if (index.bytes >= index.maxBytes * 0.9) break
      try {
        const list = await job.load()
        if (!live() || !index) return
        const st = store.getState()
        // The newest page replaces what was kept: messages deleted, hidden or edited since are
        // dropped, and older ones (which can't be checked without fetching everything) go too.
        const map = channelServers(st)
        index.reconcile(job.bucket, docsFor(st, job.bucket, list, map), msgIds(list), true)
        // What is loaded right now (older history scrolled to, for one) stays.
        const loaded = st.messages[job.bucket]
        if (loaded) index.add(docsFor(st, job.bucket, loaded, map))
        index.filled[job.bucket] = acct.time.now()
      } catch {
        // Gone or not readable: nothing to index.
      }
      if (!live()) return
      done += 1
      report({ state: 'backfilling', done, total: todo.length })
      scheduleSave()
      await wait(BACKFILL_GAP_MS)
    }
    if (live()) {
      report({ state: 'idle' })
      scheduleSave()
    }
  }

  const start = async (g: number) => {
    if (!index || !owner || !ownerPrefix) return
    if (mode === 'full') {
      report({ state: 'loading', error: null })
      try {
        await index.load(blobs(), ownerPrefix)
      } catch {
        if (g === gen) report({ error: "Couldn't read the saved index." })
      }
      if (g !== gen) return
      await reconcile(g)
    }
    if (g !== gen) return
    const s = store.getState()
    indexMessages(s)
    indexMembers(s)
    report({ state: 'idle' })
    if (mode === 'full') {
      scheduleSave()
      void backfill(g)
    }
  }

  const reset = () => {
    gen += 1
    saveTimer?.()
    saveTimer = null
    index = null
    seenMessages = new Map()
    seenMembers = new Map()
    verified.clear()
  }

  // A new account (or none, after logout): the previous account's device copy is removed, never
  // saved again. Runs at once, so changes that
  // follow each other can't interleave.
  const switchOwner = (who: string | null, guest: boolean) => {
    const before = ownerPrefix
    const hadAccount = owner !== null && owner !== 'guest'
    reset()
    if (before && hadAccount) void wipeDevice(before)
    owner = who
    ownerId = idOf(who)
    ownerPrefix = who === null || guest ? null : prefix(who)
    mode = 'off'
    loadPalettePrefs(who)
    applyMode(effectiveMode(usePaletteUi.getState().prefs.index, guest))
  }

  // Turns the index on, off, or between memory and this device.
  const applyMode = (next: IndexMode) => {
    const before = mode
    mode = next
    if (!owner || next === 'off') {
      reset()
      mode = next
      if (ownerPrefix && before === 'full') void wipeDevice(ownerPrefix)
      useIndexStatus.setState({ ...IDLE, mode: next })
      return
    }
    if (index && before === next) return
    if (index && before !== 'off') {
      // Memory and device switch: keep what is indexed.
      index.maxBytes = next === 'full' ? FULL_MAX_BYTES : LOADED_MAX_BYTES
      index.trim()
      if (next === 'loaded' && ownerPrefix) void wipeDevice(ownerPrefix)
      const g = ++gen
      if (next === 'full') {
        index.touchAll()
        void (async () => {
          await flush()
          if (g === gen) void backfill(g)
        })()
      }
      report({ state: 'idle' })
      return
    }
    reset()
    mode = next
    index = new PaletteIndex(next === 'full' ? FULL_MAX_BYTES : LOADED_MAX_BYTES)
    report({ state: 'idle', error: null })
    void start(gen)
  }

  // Empties the index (and what this device kept). Loaded conversations are not indexed again
  // until they change; Full mode backfills again next session.
  const clearIndex = async () => {
    if (index) {
      gen += 1
      index.clear()
      for (const [key, list] of Object.entries(store.getState().messages))
        seenMessages.set(key, list)
    }
    const g = gen
    if (ownerPrefix) await wipeDevice(ownerPrefix)
    if (g !== gen) return
    report({ state: 'idle', done: 0, total: 0, error: null })
  }

  // Starts following the store and live events; returns the cleanup.
  let stop: (() => void) | null = null
  const startIndexSync = () => {
    if (stop) return stop
    const unsub = store.subscribe(onState)
    const untap = tapWs(onEvent)
    const s = store.getState()
    switchOwner(s.me?.username ?? (s.guest ? 'guest' : null), s.guest)
    const onHide = () => {
      if (document.visibilityState === 'hidden') void flush()
    }
    if (typeof document !== 'undefined') document.addEventListener('visibilitychange', onHide)
    const cleanup = () => {
      if (stop !== cleanup) return
      stop = null
      unsub()
      untap()
      if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', onHide)
      // Closing the app (not a logout): what is indexed stays on this device.
      void flush()
      reset()
      owner = null
      ownerId = null
      ownerPrefix = null
      mode = 'off'
      useIndexStatus.setState(IDLE)
    }
    stop = cleanup
    return cleanup
  }

  const setIndexModeNow = (next: IndexMode) => {
    const s = store.getState()
    applyMode(effectiveMode(next, s.guest))
  }

  // For tests: the internals that follow the store.
  const __sync = {
    onState,
    onEvent,
    switchOwner,
    reconcile: () => reconcile(gen),
    settled: async () => {
      await saving
      await wiping
    },
  }

  return {
    useIndexStatus,
    __sync,
    instanceSource,
    registerIndexSource,
    indexSource: sourceOf,
    indexDocs,
    dropIndexBucket,
    dropIndexWhere,
    dropIndexIn,
    paletteIndex,
    channelServers,
    docVisible,
    applyMode,
    clearIndex,
    startIndexSync,
    setIndexModeNow,
    dispose() {
      if (stop) stop()
      else reset()
      sources.clear()
      sources.set(instanceSource.id, { source: instanceSource, by: instanceSource })
      useIndexStatus.setState(IDLE)
    },
  }
}
export const useIndexStatus = accountBoundStore<IndexStatus>(acct => acct.indexer.useIndexStatus)
export const registerIndexSource = (holder: Holder) =>
  client.shown().indexer.registerIndexSource(holder)
export const indexSource = (id: string) => client.shown().indexer.indexSource(id)
export const indexDocs = (docs: IndexDoc[]) => client.shown().indexer.indexDocs(docs)
export const dropIndexBucket = (bucket: string) => client.shown().indexer.dropIndexBucket(bucket)
export const dropIndexWhere = (pred: (doc: IndexDoc) => boolean) =>
  client.shown().indexer.dropIndexWhere(pred)
export const dropIndexIn = (bucket: string, pred: (doc: IndexDoc) => boolean) =>
  client.shown().indexer.dropIndexIn(bucket, pred)
export const paletteIndex = () => client.shown().indexer.paletteIndex()
export const channelServers = (s: RChatState) => client.shown().indexer.channelServers(s)
export const docVisible = (s: RChatState, doc: IndexDoc) =>
  client.shown().indexer.docVisible(s, doc)
export const applyMode = (mode: IndexMode) => client.shown().indexer.applyMode(mode)
export const clearIndex = () => client.shown().indexer.clearIndex()
export const startIndexSync = () => client.shown().indexer.startIndexSync()
export const setIndexModeNow = (mode: IndexMode) => client.shown().indexer.setIndexModeNow(mode)
export const __sync: ReturnType<typeof createPaletteIndexer>['__sync'] = {
  onState: (...args) => client.shown().indexer.__sync.onState(...args),
  onEvent: event => client.shown().indexer.__sync.onEvent(event),
  switchOwner: (...args) => client.shown().indexer.__sync.switchOwner(...args),
  reconcile: () => client.shown().indexer.__sync.reconcile(),
  settled: () => client.shown().indexer.__sync.settled(),
}
