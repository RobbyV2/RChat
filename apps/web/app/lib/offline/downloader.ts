import type { DmSummary, Message, WsEvent } from '../api/gen'
import { refusalOf } from '../api_errors'
import type { AccountSession } from '../client/session'
import type { Time } from '../clock'
import { hostedSwitches } from '../place/features'
import type { OfflineOwner } from '../platform/offline_store'
import { constrainedNetwork } from '../platform/offline_status'
import { openDownloads, type DownloadStore } from '../platform/web_downloads'
import { StaleCopy } from '../platform/web_offline_store'
import { withReaction } from '../reactions'
import { hashBlob } from '../sha256'
import type { Scope } from './copy_layout'
import {
  displayed,
  downloadable,
  validateBatch,
  type Destination,
  type Download,
  type LocalFile,
} from './download'
import { channelAllowed } from './owner'
import { downloadSchedule } from './room_events'
import { MIB } from './retention'

function wait(clock: Time, ms: number, signal: AbortSignal) {
  signal.throwIfAborted()
  if (ms <= 0) return Promise.resolve()
  return new Promise<void>((resolve, reject) => {
    const cancel = () => {
      stop()
      reject(signal.reason)
    }
    const stop = clock.after(ms, () => {
      signal.removeEventListener('abort', cancel)
      resolve()
    })
    signal.addEventListener('abort', cancel, { once: true })
  })
}

export class Pacing {
  private next = 0
  constructor(private clock: Time) {}
  async take(gap: number, signal: AbortSignal) {
    await wait(this.clock, this.next - this.clock.elapsed(), signal)
    signal.throwIfAborted()
    this.next = this.clock.elapsed() + Math.max(100, gap)
  }
  retry(seconds: number) {
    this.next = Math.max(this.next, this.clock.elapsed() + Math.min(seconds, 3600) * 1000)
  }
}

export class Downloader {
  private opened?: Promise<DownloadStore>
  private stopped = new AbortController()
  private jobs = new Map<Scope, AbortController>()
  private queue = Promise.resolve()
  private events = Promise.resolve()
  private pace: Pacing
  private files: Pacing
  private active: Scope | null = null
  private notes = new Map<Scope, string>()
  problem = false

  constructor(
    private account: AccountSession,
    private owner: OfflineOwner,
    private current: () => boolean,
    private changed: () => void
  ) {
    this.pace = new Pacing(account.time)
    this.files = new Pacing(account.time)
  }

  private check() {
    if (!this.current() || this.stopped.signal.aborted) throw new Error('The account changed.')
  }
  store() {
    this.check()
    this.opened ??= openDownloads(this.owner).catch(error => {
      this.opened = undefined
      throw error
    })
    return this.opened
  }
  private now() {
    return Math.floor(this.account.time.now() / 1000)
  }
  private blocked = (m: Message) =>
    Object.hasOwn(this.account.store.getState().blocked, m.author.username)
  state(s: Scope) {
    if (this.jobs.has(s)) return this.active === s ? 'Downloading' : 'Queued'
    return this.notes.get(s) ?? null
  }
  async list() {
    return (await this.store()).list()
  }
  async *scan(download: Download, query = {}) {
    const stream = (await this.store()).scan(download, query)
    for await (const page of stream) yield page
  }
  available(server: string | null) {
    const s = this.account.store.getState()
    return !!s.instance?.features.bulk && !!hostedSwitches(s, server).part('bulk')
  }

  target(scope: Scope, server: string | null): Destination | null {
    const id = Number(scope.slice(2))
    const s = this.account.store.getState()
    if (server) {
      const channel = s.servers[server]?.channels.find(c => c.id === id)
      if (
        !scope.startsWith('c:') ||
        !channel ||
        !channelAllowed(this.account, server, id, channel.kind === 'voice')
      )
        return null
      return { scope, server, label: channel.name, sensitive: !!channel.sensitive }
    }
    const dm = s.dms.find(d => d.id === id)
    return dm && scope.startsWith('d:') ? this.dm(dm) : null
  }
  private dm(dm: DmSummary): Destination | null {
    if (dm.closed || Object.hasOwn(this.account.store.getState().blocked, dm.other.username))
      return null
    return { scope: `d:${dm.id}`, server: null, label: dm.other.username, sensitive: false }
  }
  async allDms() {
    const targets = new Map<Scope, Destination>()
    let cursor: string | null = null
    const seen = new Set<string>()
    do {
      this.check()
      const page = await this.account.offlineDms(cursor, this.owner.signal)
      for (const dm of page.items) {
        const target = this.dm(dm)
        if (target) targets.set(target.scope, target)
      }
      cursor = page.next
      if (cursor && seen.has(cursor)) throw new Error('Invalid conversation list')
      if (cursor) seen.add(cursor)
    } while (cursor)
    this.check()
    return [...targets.values()]
  }
  server(name: string) {
    const targets: Destination[] = []
    for (const c of this.account.store.getState().servers[name]?.channels ?? []) {
      const t = this.target(`c:${c.id}`, name)
      if (t) targets.push(t)
    }
    return targets
  }

  pause(s: Scope) {
    this.jobs.get(s)?.abort()
    this.jobs.delete(s)
    this.notes.delete(s)
    this.changed()
  }

  async enqueue(targets: Destination[], fileLimit: number, resume = false, metered = false) {
    const store = await this.store()
    for (const target of targets) {
      this.check()
      const { scope } = target
      if (this.jobs.has(scope)) continue
      const before = await store.get(scope)
      const copy =
        resume && before?.pending && !before.denied
          ? before
          : await store.start(target, this.now(), fileLimit, before)
      const job = new AbortController()
      this.jobs.set(scope, job)
      this.notes.delete(scope)
      this.changed()
      const signal = AbortSignal.any([job.signal, this.owner.signal, this.stopped.signal])
      this.queue = this.queue
        .then(async () => {
          if (signal.aborted) return
          this.active = scope
          this.changed()
          try {
            await this.run(store, copy, signal, metered)
          } catch (error) {
            if (signal.aborted) return
            const status = refusalOf(error).status
            if (status === 403 || status === 404) {
              await this.revoke(store, scope)
            } else
              this.notes.set(
                scope,
                error instanceof DOMException && error.name === 'QuotaExceededError'
                  ? 'Storage full. Free space and resume.'
                  : 'Interrupted. Resume to try again.'
              )
          } finally {
            if (this.jobs.get(scope) === job) this.jobs.delete(scope)
            this.active = null
            this.changed()
          }
        })
        .catch(() => {
          this.problem = true
          this.changed()
        })
    }
  }

  private async attachments(d: Download, rows: Message[], signal: AbortSignal) {
    const { fileLimit, files } = d.pending!
    const out: LocalFile[] = []
    if (!fileLimit) return out
    let left = Math.min(32 * MIB, 512 * MIB - files)
    for (const m of rows) {
      const f = m.media
      if (
        !f ||
        f.kind !== 'server' ||
        f.removed ||
        f.expires_at != null ||
        !f.size ||
        f.size > Math.min(fileLimit, left) ||
        this.blocked(m) ||
        !downloadable(d.scope, m)
      )
        continue
      await this.files.take(500, signal)
      this.check()
      try {
        const blob = await this.account.offlineMedia(f.id, d.server ?? undefined, signal, f.size)
        if (blob.size !== f.size) continue
        const hash = await hashBlob(blob)
        if (f.sha256 && hash !== f.sha256) continue
        out.push({ id: m.id, blob, hash })
        left -= blob.size
      } catch (error) {
        signal.throwIfAborted()
        const refusal = refusalOf(error)
        if (refusal.status === 429) this.files.retry(refusal.retryAfter ?? 2)
      }
    }
    return out
  }

  private async run(store: DownloadStore, d: Download, signal: AbortSignal, metered: boolean) {
    const { scope, server } = d
    let retries = 0
    while (d.pending) {
      this.check()
      const limits = this.account.store.getState().instance?.limits.bulk
      await this.pace.take(limits?.gap_ms ?? 2000, signal)
      if (!metered && constrainedNetwork()) {
        this.notes.set(scope, 'Paused on a metered connection.')
        return
      }
      if (
        server &&
        !this.account.viewing.instanceTarget(
          this.account.store.getState(),
          server,
          Number(scope.slice(2))
        )
      ) {
        await this.account.store.getState().discoverChannels(server, true)
      }
      const allowed = () =>
        this.available(server) &&
        (server
          ? !!this.target(scope, server)
          : !Object.hasOwn(this.account.store.getState().blocked, d.label))
      this.check()
      if (!allowed()) {
        this.notes.set(scope, 'Open this conversation to check access.')
        return
      }
      const before = d.pending.before ?? undefined
      try {
        const id = Number(scope.slice(2))
        if (
          server &&
          this.account.store
            .getState()
            .servers[server]?.channels.some(c => c.id === id && c.kind === 'voice')
        ) {
          const schedule = await downloadSchedule(this.account, server, id, signal, async () => {
            await this.pace.take(limits?.gap_ms ?? 2000, signal)
            this.check()
            if (!allowed() || (!metered && constrainedNetwork())) throw new StaleCopy()
          })
          this.check()
          if (!allowed() || !channelAllowed(this.account, server, id, true)) throw new StaleCopy()
          await store.saveSchedule(d, schedule, this.now(), signal)
          this.changed()
          return
        }
        const page = await this.account.offlineBulkMessages(
          scope,
          before,
          Math.min(2000, limits?.page_messages ?? 2000),
          signal
        )
        if (page.scope !== scope) throw new Error('Unexpected history destination')
        validateBatch(d, page.messages, page.next)
        const files = page.forum?.config.hide_downloads
          ? []
          : await this.attachments(d, page.messages, signal)
        this.check()
        if (!allowed()) throw new StaleCopy()
        d = await store.append(
          d,
          page.messages,
          page.next,
          this.now(),
          files,
          signal,
          this.blocked,
          page.forum
        )
        retries = 0
        this.changed()
      } catch (e) {
        if (e instanceof StaleCopy) {
          const newer = await store.get(scope)
          if (newer?.pending && newer.pending.id === d.pending?.id && !newer.denied) {
            d = newer
            continue
          }
        }
        const { status, retryAfter } = refusalOf(e)
        if ((status !== 429 && status !== 503) || retries++ >= 5) throw e
        this.pace.retry(retryAfter ?? 2)
      }
    }
  }

  private async revoke(store: DownloadStore, scope: Scope) {
    this.pause(scope)
    const d = await store.get(scope)
    if (d && !d.denied) await store.deny(d)
    this.changed()
  }

  event(ev: WsEvent) {
    const invalid = (test: (d: Download) => boolean) =>
      this.schedule(async store => {
        for (const copy of await store.list()) if (test(copy)) await this.revoke(store, copy.scope)
      })
    switch (ev.type) {
      case 'channel_deleted':
      case 'channel_perms_changed':
        return invalid(d => d.scope === `c:${ev.channel_id}`)
      case 'channel_updated':
        return invalid(d => d.scope === `c:${ev.channel.id}`)
      case 'server_deleted':
        return invalid(d => d.server === ev.name)
      case 'server_renamed':
        return invalid(d => d.server === ev.old_name)
      case 'channels_perms_changed':
      case 'roles_changed':
      case 'role_updated':
      case 'members_purged':
        return invalid(d => d.server === ev.server)
      case 'member_roles_changed':
      case 'admin_changed':
      case 'member_left':
      case 'member_kicked':
      case 'server_banned':
        if (ev.username === this.owner.username) invalid(d => d.server === ev.server)
        return
      case 'dm_closed':
        return invalid(d => d.scope === `d:${ev.dm_id}`)
      case 'user_blocked':
        return invalid(() => true)
      case 'message_deleted':
      case 'messages_deleted':
      case 'message_updated':
      case 'media_removed':
      case 'reaction_added':
      case 'reaction_removed':
      case 'message_pinned':
      case 'message_unpinned':
      case 'poll_updated': {
        const dm = ev.type === 'message_updated' ? ev.message?.dm_id : ev.dm_id
        const scope: Scope | null = ev.channel_id ? `c:${ev.channel_id}` : dm ? `d:${dm}` : null
        const ids = (
          ev.type === 'message_deleted'
            ? [ev.id]
            : ev.type === 'messages_deleted'
              ? ev.ids
              : ev.type === 'message_updated'
                ? [ev.message?.id ?? ev.id]
                : [ev.message_id]
        ).filter((id): id is number => typeof id === 'number')
        const transform = (m: Message) => {
          switch (ev.type) {
            case 'message_updated':
              return ev.message && !this.blocked(ev.message) ? ev.message : null
            case 'media_removed':
              return { ...m, media: null }
            case 'message_pinned':
              return { ...m, pinned_at: ev.pinned_at }
            case 'message_unpinned':
              return { ...m, pinned_at: null }
            case 'poll_updated':
              return { ...m, poll: ev.poll }
            case 'reaction_added':
            case 'reaction_removed':
              return withReaction(
                m,
                ev.emoji,
                ev.type === 'reaction_added',
                ev.username === this.owner.username,
                this.now(),
                ev.count
              )
            default:
              return null
          }
        }
        this.schedule(async store => {
          const candidates = scope
            ? [await store.get(scope)]
            : (await store.list()).filter(d => !d.server)
          for (const d of candidates)
            if (d) {
              await store.change(
                d,
                ids,
                transform,
                ev.type === 'message_deleted' || ev.type === 'messages_deleted'
              )
              this.changed()
            }
        })
      }
    }
  }
  private schedule(work: (store: DownloadStore) => Promise<void>) {
    this.events = this.events
      .then(async () => {
        if (!this.current()) return
        const store = await this.store()
        for (let n = 0; ; n++) {
          try {
            await work(store)
            return
          } catch (error) {
            if (!(error instanceof StaleCopy) || n >= 4) throw error
          }
        }
      })
      .catch(() => {
        this.problem = true
        this.changed()
      })
  }
  async remove(d: Download) {
    this.pause(d.scope)
    const store = await this.store()
    const latest = await store.get(d.scope)
    if (latest) await store.remove(latest)
    this.changed()
  }
  async clearFiles(d: Download) {
    this.pause(d.scope)
    await (await this.store()).clearFiles(d)
    this.changed()
  }
  refresh(d: Download, metered: boolean) {
    return this.enqueue([d], (d.pending ?? displayed(d)).fileLimit, false, metered)
  }
  close() {
    this.stopped.abort()
    void this.opened?.then(
      store => store.close(),
      () => {}
    )
  }
}
