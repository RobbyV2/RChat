import type { Book } from '../client/book'
import type { AccountSession } from '../client/session'
import type { Feedback } from '../actions/types'
import type { Cancel } from '../clock'
import { KeyScope } from '../client/keys'
import type { P2pApp } from '../p2p/app/runtime'
import type { RecordStore, RecordTable } from '../platform/records'
import { webRecords } from '../platform/web_records'
import { defineSetting } from '../settings'
import { listen } from './capture'
import { watchActivity } from './events'
import { exportCsv, exportJson } from './export'
import { recorder, type Recorder } from './recorder'
import { readEntry } from './redact'
import { forget, moveIdentity, parsePrefs, prefsKey, prune, tableName } from './retention'
import type { LogEntry, LogPrefs } from './types'

const settings = defineSetting<LogPrefs, [string]>({
  scope: 'device',
  key: prefsKey,
  decode: parsePrefs,
  encode: value => JSON.stringify(value),
})

export interface LogSnapshot {
  entries: LogEntry[]
  durable: boolean
  prefs: Readonly<LogPrefs>
  failed: boolean
}

export type LogFormat = 'json' | 'csv'

const sessions = new WeakMap<AccountSession, CommandLog>()
const writers = new Map<string, CommandLog>()
const closing = new Map<string, Promise<void>>()
export const UNDO_MS = 10_000

// One writer for the exact origin, account and session that started the command. The account
// object itself can be reused on sign-in, so even removal uses its original key.
export class CommandLog {
  readonly account: string
  private readonly scope: string
  private readonly mark: AbortSignal
  private readonly table: RecordTable<LogEntry>
  private readonly log: Recorder
  private readonly stop: () => void
  private readonly listeners = new Set<() => void>()
  private prefs: LogPrefs
  private generation = 0
  private failed = false
  private undoable?: { id: string; run: NonNullable<Feedback['undo']>; cancel: Cancel }
  private finished?: Promise<void>

  static current(owner: AccountSession) {
    const log = sessions.get(owner)
    return log?.active() ? log : undefined
  }

  paused = () => !this.prefs.on
  preferences = () => ({ ...this.prefs })

  static async open(owner: AccountSession, records: RecordStore = webRecords) {
    const scope = owner.keys.exactAccount()
    const mark = owner.lifetime.sessionMark()
    const previous = sessions.get(owner)
    if (previous?.active()) return previous
    if (previous) await previous.signOut()
    while (closing.has(scope)) await closing.get(scope)
    if (scope !== owner.keys.exactAccount() || mark.aborted) throw new Error('The account changed')
    const current = sessions.get(owner)
    if (current?.active()) return current
    if (writers.has(scope)) throw new Error('This account already has an open log')
    const made = new CommandLog(owner, records, scope, mark)
    sessions.set(owner, made)
    writers.set(scope, made)
    return made
  }

  // The book calls this after a committed ownership change. Recheck the live identity
  // after import so stale book data cannot move records to an unrelated account.
  static moveAttached(from: string, to: string, local: string, ik: string) {
    const source = writers.get(from)
    const destination = writers.get(to)
    const app = destination?.owner.identities.get(local)
    if (source && destination && app && app.useP2p.getState().ik === ik)
      return source.moveTo(destination, app)
  }

  static async removeAccount(origin: string, username: string, records: RecordStore = webRecords) {
    const scope = KeyScope.exact(origin, username)
    while (closing.has(scope)) await closing.get(scope)
    const writer = writers.get(scope)
    if (writer) return writer.remove()
    const removed = forget(records, scope)
    closing.set(scope, removed)
    try {
      await removed
      settings.clear(scope)
    } finally {
      if (closing.get(scope) === removed) closing.delete(scope)
    }
  }

  private constructor(
    private readonly owner: AccountSession,
    private readonly records: RecordStore,
    scope: string,
    mark: AbortSignal
  ) {
    this.scope = scope
    this.mark = mark
    this.account = owner.id
    this.prefs = settings.read(scope)
    this.table = records.open<LogEntry>(tableName(scope))
    this.log = recorder({
      table: this.table,
      prefs: () => this.prefs,
      now: () => owner.time.now(),
      later: (fn, ms) => owner.time.after(ms, fn),
      failed: () => {
        if (this.failed) return
        this.failed = true
        this.changed()
      },
      changed: this.changed,
    })
    this.stop = listen(owner, event => {
      if (!this.active() || !this.prefs.on) return
      const generation = this.generation
      return watchActivity(
        owner,
        this.log,
        event,
        () => generation === this.generation && this.active() && this.prefs.on,
        this.remember
      )
    })
    mark.addEventListener('abort', this.ended, { once: true })
    void this.log.start()
  }

  active = () =>
    !this.finished &&
    !this.mark.aborted &&
    this.scope === this.owner.keys.exactAccount() &&
    this.account === this.owner.id &&
    sessions.get(this.owner) === this

  private assertActive() {
    if (!this.active()) throw new Error('The account changed')
  }

  private changed = () => {
    for (const listener of this.listeners) listener()
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener)
    return () => void this.listeners.delete(listener)
  }

  private expire = () => {
    const previous = this.undoable
    if (!previous) return
    this.undoable = undefined
    previous.cancel()
    this.log.undo(previous.id, 'expired')
    this.changed()
  }

  private remember = (id: string, run: NonNullable<Feedback['undo']>) => {
    this.expire()
    this.undoable = { id, run, cancel: this.owner.time.after(UNDO_MS, this.expire) }
    return () => this.undo(id)
  }

  undo = async (id: string) => {
    this.assertActive()
    const entry = this.undoable
    if (!entry || entry.id !== id) throw new Error('Undo expired')
    this.undoable = undefined
    entry.cancel()
    let used = false
    try {
      await entry.run()
      used = true
    } finally {
      if (this.active()) {
        this.log.undo(id, used ? 'used' : 'expired')
        this.changed()
      }
    }
  }

  private ended = () => {
    void this.signOut().catch(() => {
      this.failed = true
      this.changed()
    })
  }

  private close(mode: 'detach' | 'signOut' | 'remove') {
    if (this.finished) return this.finished
    this.generation++
    this.expire()
    this.mark.removeEventListener('abort', this.ended)
    this.stop()
    if (sessions.get(this.owner) === this) sessions.delete(this.owner)
    if (writers.get(this.scope) === this) writers.delete(this.scope)
    const clear = mode === 'remove' || (mode === 'signOut' && !this.prefs.keep_after_sign_out)
    const done = (async () => {
      if (clear) {
        await this.log.discard()
        await forget(this.records, this.scope)
      } else await this.log.flush()
      if (mode === 'remove' && !settings.clear(this.scope))
        throw new Error('Could not remove command log settings')
    })()
    this.finished = done
    closing.set(this.scope, done)
    const release = () => {
      if (closing.get(this.scope) === done) closing.delete(this.scope)
    }
    void done.then(release, release)
    this.changed()
    this.listeners.clear()
    return done
  }

  detach = () => this.close('detach')
  signOut = () => this.close('signOut')
  remove = () => this.close('remove')

  setPreferences = async (update: Partial<Omit<LogPrefs, 'v'>>) => {
    this.assertActive()
    const prefs = parsePrefs(JSON.stringify({ ...this.prefs, ...update, v: 1 }))
    if (prefs.on !== this.prefs.on) {
      this.generation++
      this.expire()
    }
    this.prefs = prefs
    const saved = settings.write(prefs, this.scope)
    this.changed()
    await this.log.afterFlush(() => prune(this.table, prefs, this.owner.time.now()))
    if (!saved) throw new Error('Preferences apply only until you close this page')
  }

  clear = async () => {
    this.assertActive()
    this.generation++
    this.expire()
    void this.log.discard()
    await this.log.afterFlush(() => this.table.clear())
    this.failed = false
    this.changed()
  }

  delete = async (id: string) => {
    this.assertActive()
    if (id === this.undoable?.id) this.expire()
    this.log.forget([id])
    await this.log.afterFlush(() => this.table.delete([id]))
    this.changed()
  }

  read = async (): Promise<LogSnapshot> => {
    this.assertActive()
    const result = await this.log.afterFlush(async () => {
      const prefs = this.prefs
      await prune(this.table, prefs, this.owner.time.now())
      const page = await this.table.list({ limit: prefs.max })
      const entries = page.flatMap(raw => {
        const entry = readEntry(raw, this.account)
        if (!entry) return []
        if (entry.undo === 'available' && entry.id !== this.undoable?.id) entry.undo = 'expired'
        return [entry]
      })
      return {
        entries,
        prefs: { ...prefs },
        durable: await this.table.durable(),
        failed: this.failed,
      }
    })
    this.assertActive()
    return result
  }

  export = async (format: LogFormat) => {
    const { entries } = await this.read()
    this.assertActive()
    const json = format === 'json'
    return {
      filename: 'command-log.' + format,
      text: json ? exportJson(this.account, entries, this.owner.time.now()) : exportCsv(entries),
      mime: json ? 'application/json' : 'text/csv;charset=utf-8',
    }
  }

  // The destination already owns the imported identity. A second move in the other direction
  // must take the two write queues in the same order.
  moveTo = async (destination: CommandLog, identity: P2pApp) => {
    if (this.scope === destination.scope) return 0
    const ik = identity.useP2p.getState().ik
    const valid = () =>
      !!ik &&
      this.active() &&
      destination.active() &&
      identity.owner === destination.owner &&
      identity.isCurrent() &&
      destination.owner.identities.get(identity.localId) === identity &&
      identity.useP2p.getState().ik === ik
    if (!valid() || !ik) throw new Error('The identity changed')
    const [a, b] = this.scope < destination.scope ? [this, destination] : [destination, this]
    this.generation++
    this.expire()
    const moved = await a.log.afterFlush(() =>
      b.log.afterFlush(async () => {
        if (!valid()) return 0
        if ((await this.table.durable()) && !(await destination.table.durable()))
          throw new Error('The destination cannot keep this history')
        await prune(this.table, this.prefs, this.owner.time.now())
        const count = await moveIdentity(
          this.table,
          destination.table,
          ik,
          destination.account,
          this.account,
          valid
        )
        await prune(destination.table, destination.prefs, destination.owner.time.now())
        return count
      })
    )
    this.changed()
    destination.changed()
    return moved
  }
}

// Reordering a book or a peer within one account changes no ownership. A failed local
// operation cannot block a sign-out or undo an already committed book update.
export function updateLogOwners(before: Book, after: Book) {
  const accounts = new Set<string>()
  const peers = new Map<string, { scope: string; local: string }>()
  for (const { origin, accounts: entries } of after.instances)
    for (const { username, identities } of entries) {
      const scope = KeyScope.exact(origin, username)
      accounts.add(scope)
      for (const peer of identities) if (peer.ik) peers.set(peer.ik, { scope, local: peer.local })
    }
  for (const { origin, accounts: entries } of before.instances)
    for (const { username, identities } of entries) {
      const scope = KeyScope.exact(origin, username)
      if (!accounts.has(scope)) {
        void CommandLog.removeAccount(origin, username).catch(() => {})
        continue
      }
      for (const { ik } of identities) {
        const to = ik && peers.get(ik)
        if (ik && to && to.scope !== scope)
          void CommandLog.moveAttached(scope, to.scope, to.local, ik)?.catch(() => {})
      }
    }
}
