import { background, refusalOf, statusOf } from '../api_errors'
import type { AccountSession } from '../client/session'
import type { OfflineStore, StoredScope, WindowAnchor } from '../platform/offline_store'
import { automaticRoom, openOfflineStore, StaleCopy } from '../platform/web_offline_store'
import { bool, jsonOr, lit, obj, str } from '../schema'
import { Ended } from '../slices/ctx'
import { readLocal, writeLocal } from '../settings'
import type { Message, WsEvent } from '../types'
import { viewKey } from '../view'
import { VIEWED_HISTORY_ENABLED } from './availability'
import { partOf, scopeOf, type Part, type Scope } from './copy_layout'
import { parseRetention, retentionJson, type Retention } from './retention'
import { channelAllowed, ownerOf, eraseOwner, rememberOwner } from './owner'
import { Downloader } from './downloader'
import type { BackupSource } from './backup'

const preference = obj({ v: lit(1), on: bool, device: str({ min: 1, max: 512 }) })
const failure = background('offline history unavailable')
const sessions = new WeakMap<AccountSession, ViewedHistory>()

export interface ViewedPart {
  scope: Scope
  part: Part
  server: string | null
}

// Bind a read or write to the same currently open list and its consent. A staff view,
// a closed DM, a guest grant and a peer visit never authorize a local hosted copy.
export function viewedPart(account: AccountSession, key?: string): ViewedPart | null {
  const s = account.store.getState()
  const v = s.view
  if (!v || s.home || s.guest || !s.me || s.staffShut === v || account.identities.coversView())
    return null
  let scope: Scope
  let server: string | null = null
  if (v.kind === 'channel') {
    if (!channelAllowed(account, v.server, v.channelId)) return null
    scope = `c:${v.channelId}`
    server = v.server
  } else {
    const dm = s.dms.find(row => row.id === v.dmId)
    if (!dm || dm.closed || Object.hasOwn(s.blocked, dm.other.username)) return null
    scope = `d:${v.dmId}`
  }
  if (key && key !== viewKey(v)) {
    const root = s.panel?.kind === 'thread' ? s.panel.root : null
    if (
      !root ||
      root.e2ee ||
      root.expires_at != null ||
      key !== 't' + root.id ||
      scopeOf(root) !== scope
    )
      return null
    return { scope, server, part: `t:${root.id}` }
  }
  return { scope, server, part: scope }
}

function viewedRow(account: AccountSession, m: Message): Message | null {
  if (
    m.kind !== 'user' ||
    !m.content ||
    m.forward ||
    m.follow ||
    m.e2ee ||
    m.unreadable ||
    m.expires_at != null ||
    Object.hasOwn(account.store.getState().blocked, m.author.username)
  )
    return null
  // A text copy has no remote fetches or quoted previews. The referenced message may
  // disappear, be hidden, or lie outside the pages this device has opened.
  return {
    id: m.id,
    created_at: m.created_at,
    edited_at: m.edited_at,
    expires_at: null,
    channel_id: m.channel_id,
    dm_id: m.dm_id,
    thread_root_id: m.thread_root_id,
    content: m.content,
    kind: m.kind,
    author: {
      username: m.author.username,
      display_name: m.author.display_name,
      avatar_kind: 'identicon',
      avatar_color: null,
      avatar_image: null,
    },
    call: null,
    media: null,
    reply_to: null,
    forward: null,
    reply_count: m.reply_count,
    embeds: [],
    pin_message_id: null,
    pinned_at: m.pinned_at,
    poll: null,
    webhook: null,
  }
}

export class ViewedHistory {
  readonly downloads: Downloader
  private opened?: Promise<OfflineStore>
  private readonly changes = new Set<() => void>()
  private generation = 0
  private failed = false
  private invalidated = 0
  private lastWrite: Promise<void> = Promise.resolve()
  private readonly stop: () => void

  constructor(
    private account: AccountSession,
    private binding: NonNullable<ReturnType<typeof ownerOf>>
  ) {
    rememberOwner(account, binding.owner)
    this.downloads = new Downloader(
      account,
      binding.owner,
      () => this.current(),
      () => this.changed()
    )
    const expire = () => this.close()
    binding.owner.signal.addEventListener('abort', expire, { once: true })
    const storage = (event: StorageEvent) => {
      if (event.key === null || event.key === binding.key) {
        this.invalidated++
        this.changed()
      }
    }
    if (typeof window !== 'undefined') window.addEventListener('storage', storage)
    const trim = account.time.every(6 * 60 * 60 * 1000, () => {
      if (this.enabled()) this.schedule(() => this.trim())
    })
    const initial = account.time.after(0, () => {
      if (this.enabled()) this.schedule(() => this.trim())
    })
    this.stop = () => {
      trim()
      initial()
      binding.owner.signal.removeEventListener('abort', expire)
      if (typeof window !== 'undefined') window.removeEventListener('storage', storage)
    }
  }

  subscribe = (notify: () => void) => {
    this.changes.add(notify)
    return () => {
      this.changes.delete(notify)
    }
  }
  snapshot = () => this.generation

  private changed() {
    this.generation++
    for (const notify of this.changes) notify()
  }

  private current() {
    const other = ownerOf(this.account)
    return (
      sessions.get(this.account) === this &&
      other?.key === this.binding.key &&
      other.device === this.binding.device &&
      other.owner.signal === this.binding.owner.signal
    )
  }

  enabled() {
    if (!this.current()) return false
    const raw = readLocal(this.binding.key)
    const value = jsonOr(raw && raw.length < 2048 ? raw : null, preference, null)
    return !!value?.on && value.device === this.binding.device
  }

  problem() {
    return this.failed
  }

  async enable(on: boolean) {
    if (!this.current()) throw new Error('The account changed.')
    const { key, device } = this.binding
    if (on === this.enabled()) return
    try {
      if (!on) {
        if (!writeLocal(key, JSON.stringify({ v: 1, device, on: false })) || this.enabled())
          throw new Error('Cannot turn off saved text')
        this.changed()
      }
      // Never grant a new binding access to a previous device's incomplete wipe.
      await this.clear()
      if (
        on &&
        (!this.current() ||
          !writeLocal(key, JSON.stringify({ v: 1, on, device })) ||
          !this.enabled())
      )
        throw new Error('Cannot save this setting')
    } catch (error) {
      if (on && this.current()) writeLocal(key, JSON.stringify({ v: 1, device, on: false }))
      this.failed = true
      throw error
    } finally {
      this.changed()
    }
  }

  async clear() {
    if (!this.current()) throw new Error('The account changed.')
    this.invalidated++
    await this.lastWrite
    await (await this.store()).clear()
    this.failed = false
    this.changed()
  }

  async remove(scope: Scope) {
    if (!this.enabled()) throw new Error('This copy is no longer open')
    this.invalidated++
    await this.lastWrite
    await (await this.store()).remove(scope)
    this.changed()
  }

  private store() {
    if (!this.current()) throw new Error('The account changed.')
    this.opened ??= openOfflineStore(this.binding.owner).catch(e => {
      this.opened = undefined
      throw e
    })
    return this.opened
  }

  retention() {
    return parseRetention(readLocal(this.binding.key + ':retention'))
  }

  async setRetention(policy: Retention) {
    if (!this.current() || !writeLocal(this.binding.key + ':retention', retentionJson(policy)))
      throw new Error('Could not save retention settings')
    await this.trim()
    this.changed()
  }

  private async trim() {
    const room = await automaticRoom()
    if (!this.current()) return
    await (
      await this.store()
    ).trim(this.retention(), Math.floor(this.account.time.now() / 1000), room)
  }

  private schedule(work: (store: OfflineStore) => Promise<void>) {
    this.invalidated++
    this.lastWrite = this.lastWrite
      .then(async () => {
        if (!this.enabled()) return
        const store = await this.store()
        if (this.enabled()) await work(store)
      })
      .catch(error => {
        if (!(error instanceof StaleCopy) && this.current()) {
          this.failed = true
          failure(error)
        }
      })
      .finally(() => this.changed())
  }

  async beforeRead(key: string) {
    if (!this.enabled()) return null
    const here = viewedPart(this.account, key)
    if (!here) return null
    const { scope, server, part } = here
    const at = this.invalidated
    await this.lastWrite
    const version = await (await this.store()).revision(scope)
    return (rows: Message[]) => {
      if (at !== this.invalidated) return
      this.schedule(async store => {
        const now = viewedPart(this.account, key)
        if (!now || now.scope !== scope || now.server !== server || now.part !== part) return
        const safe: Message[] = []
        for (const row of rows) {
          if (scopeOf(row) !== scope || partOf(row) !== part) return
          const text = viewedRow(this.account, row)
          if (text) safe.push(text)
        }
        if (!rows.length) return
        const range = { part, from: rows[0].id, to: rows[rows.length - 1].id }
        await store.apply(scope, server, {
          version,
          opened: Math.floor(this.account.time.now() / 1000),
          retention: this.retention(),
          label: this.downloads.target(scope, server)?.label,
          sensitive: this.downloads.target(scope, server)?.sensitive,
          event: { kind: 'viewed', rows: safe, range },
        })
        await this.trim()
      })
    }
  }

  forget(scope: Scope) {
    this.schedule(store => store.remove(scope))
  }

  async list(after?: Scope) {
    if (!this.enabled()) return []
    await this.lastWrite
    const rows = await (await this.store()).list(after)
    return this.enabled() ? rows : []
  }

  async backupSource(): Promise<BackupSource> {
    if (!this.enabled()) throw new Error('Offline storage is disabled')
    await this.lastWrite
    const store = await this.store()
    const records = await store.list()
    const scopes: BackupSource['scopes'] = []
    for (const record of records) {
      const rows = await store.all(record.scope)
      scopes.push({
        scope: record.scope,
        server: record.server,
        label: record.label,
        sensitive: record.sensitive,
        rows,
        count: rows.length,
        sha256: '',
      })
    }
    return {
      origin: this.account.conn.origin,
      instance: this.binding.owner.instance,
      username: this.binding.owner.username,
      exportedAt: this.account.time.now(),
      scopes,
    }
  }

  async restoreSource(source: BackupSource) {
    if (!this.enabled()) throw new Error('Offline storage is disabled')
    if (
      source.origin !== this.account.conn.origin ||
      source.instance !== this.binding.owner.instance ||
      source.username !== this.binding.owner.username
    )
      throw new Error('This backup belongs to another account')
    if (source.scopes.some(row => row.scope.startsWith('c:') !== !!row.server))
      throw new Error('Backup conversation owner is invalid')
    this.invalidated++
    await this.lastWrite
    const store = await this.store()
    await store.clear()
    const opened = Math.floor(this.account.time.now() / 1000)
    for (const record of source.scopes) {
      if (!record.rows.length) continue
      for (const row of record.rows) {
        if (row.e2ee || row.media || row.forward || row.follow)
          throw new Error('Backup contains unsupported private data')
      }
      const ids = record.rows.map(row => row.id)
      const from = Math.min(...ids)
      const to = Math.max(...ids)
      await store.apply(record.scope, record.server, {
        version: await store.revision(record.scope),
        opened,
        label: record.label,
        sensitive: record.sensitive,
        retention: this.retention(),
        event: {
          kind: 'page',
          rows: record.rows,
          span: [from, to],
          cursor: 'backup',
          floor: null,
          floorId: null,
        },
      })
    }
    this.changed()
  }

  async read(here: ViewedPart, anchor: WindowAnchor) {
    const allowed = () => {
      const view = viewedPart(this.account, here.part.replace(':', ''))
      return this.enabled() && view?.scope === here.scope && view.server === here.server
    }
    if (!allowed()) return null
    await this.lastWrite
    const store = await this.store()
    const meta = await store.scope(here.scope)
    if (!meta || meta.server !== here.server) return null
    const data = await store.window(here.scope, here.part, anchor)
    if (meta.ver !== (await store.revision(here.scope))) return null
    if (!allowed()) return null
    return {
      ...data,
      rows: data.rows.filter(
        m => !Object.hasOwn(this.account.store.getState().blocked, m.author.username)
      ),
    }
  }

  event(ev: WsEvent) {
    if (
      ev.type === 'e2ee_device' &&
      ev.state === 'revoked' &&
      ev.username === this.binding.owner.username &&
      ev.device_id === this.binding.device
    ) {
      void this.erase().catch(failure)
      return
    }
    this.downloads.event(ev)
    if (!this.enabled()) return
    const removeMatching = (matches: (entry: StoredScope) => boolean) => {
      this.schedule(async store => {
        let after: Scope | undefined
        for (;;) {
          const rows = await store.list(after)
          for (const row of rows) if (matches(row)) await store.remove(row.scope)
          if (rows.length < 50) break
          after = rows.at(-1)?.scope
        }
      })
    }
    const serverGone = (server: string) => removeMatching(row => row.server === server)
    switch (ev.type) {
      case 'channel_deleted':
      case 'channel_perms_changed':
        return this.forget(`c:${ev.channel_id}`)
      case 'channel_updated':
        return this.forget(`c:${ev.channel.id}`)
      case 'server_deleted':
        return serverGone(ev.name)
      case 'server_renamed':
        return serverGone(ev.old_name)
      case 'roles_changed':
      case 'role_updated':
      case 'members_purged':
      case 'channels_perms_changed':
        return serverGone(ev.server)
      case 'server_banned':
      case 'member_left':
      case 'member_kicked':
      case 'member_roles_changed':
      case 'admin_changed':
        if (ev.username === this.binding.owner.username) serverGone(ev.server)
        return
      case 'dm_closed':
        return this.forget(`d:${ev.dm_id}`)
      case 'user_blocked':
      case 'resync':
        this.schedule(store => store.clear())
        return
      case 'message_deleted':
      case 'messages_deleted':
      case 'message_updated': {
        const ids =
          ev.type === 'messages_deleted'
            ? ev.ids
            : ev.type === 'message_deleted'
              ? [ev.id]
              : [ev.message ? ev.message.id : ev.id]
        const dm = ev.type === 'message_updated' ? ev.message?.dm_id : ev.dm_id
        const scope: Scope | null = ev.channel_id ? `c:${ev.channel_id}` : dm ? `d:${dm}` : null
        if (!scope) return removeMatching(row => row.server === null)
        this.schedule(async store => {
          const info = await store.scope(scope)
          if (info)
            await store.apply(scope, info.server, {
              event: { kind: 'live', rows: [], deleted: ids },
            })
          else await store.remove(scope)
        })
      }
    }
  }

  close() {
    this.downloads.close()
    this.stop()
    if (sessions.get(this.account) === this) sessions.delete(this.account)
    void this.opened?.then(
      store => store.close(),
      () => {}
    )
    this.changed()
  }

  matches(key: string, device: string) {
    return key === this.binding.key && device === this.binding.device && this.current()
  }

  erase() {
    this.close()
    return eraseOwner(this.account.conn, this.binding.owner)
  }
}

export function viewedHistory(account: AccountSession) {
  if (!VIEWED_HISTORY_ENABLED) return null
  const binding = ownerOf(account)
  const existing = sessions.get(account)
  if (binding && existing?.matches(binding.key, binding.device)) return existing
  if (!binding) return null
  existing?.close()
  const history = new ViewedHistory(account, binding)
  sessions.set(account, history)
  return history
}

export function forgetViewed(account: AccountSession) {
  const held = sessions.get(account)
  if (held) void held.erase().catch(failure)
  else if (VIEWED_HISTORY_ENABLED) {
    const owner = ownerOf(account)
    if (!owner) return
    void eraseOwner(account.conn, owner.owner).catch(failure)
  }
}

export async function loadViewed(
  account: AccountSession,
  key: string,
  fetchPage: () => Promise<Message[]>
) {
  const history = viewedHistory(account)
  const place = history ? viewedPart(account, key) : null
  const mark = account.lifetime.sessionMark()
  const before = account.store.getState().view
  const accept =
    history && place && history.enabled() ? await history.beforeRead(key).catch(failure) : null
  if (
    mark.aborted ||
    account.store.getState().view !== before ||
    (accept && !viewedPart(account, key))
  )
    throw new Ended('The view ended')
  try {
    const rows = await fetchPage()
    accept?.(rows)
    return rows
  } catch (error) {
    const refusal = refusalOf(error)
    if (history && place && (refusal.kind === 'offline' || statusOf(error) === 0)) {
      const local = await history.read(place, { latest: true }).catch(() => null)
      if (local?.rows.length) return local.rows
    }
    if (history && (statusOf(error) === 403 || statusOf(error) === 404)) {
      if (place) history.forget(place.scope)
    }
    throw error
  }
}
