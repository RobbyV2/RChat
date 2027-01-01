// Scheduled P2P messages: kept in this device's `scheduled` store and sent by the tab that runs
// the account's node, while it runs. A message more than `MISSED_MS` late asks before it is
// sent, and one cut off by a closed tab is never sent again without asking.

import { embedsProblem, readEmbeds } from '../rich_embeds'
import type { RichEmbed } from '../types'
import {
  MISSED_MS,
  scheduleProblem,
  SEND_FAILED,
  DEFER_MAX_MS,
  WAITING_SLOW,
  SLOW_FAILED,
} from '../scheduled'
import { b64u, randomBytes } from './canonical'
import { type Attachment, isEventId } from './content'
import type { P2pDatabase, ScheduledRecord } from './db'
import { bodyTooLong, DmError, TOO_LONG_TEXT } from './dm'
import { ServerError, SlowModeError } from './server/types'
import { ScheduledRows } from './scheduled_rows'
import { realClock, type Clock } from './session'
import { answer, core } from './core_load'
import { storedText } from './store_adapter'
import { isRecord } from '../bytes'

export const SCHEDULED_ID_LEN = 16

// How often due rows are looked at besides the timer.
export const CHECK_MS = 60_000

export interface DraftTarget {
  room: string
  ch: string | null
  thread: string | null
}

// A draft names a room and, optionally, its channel and thread.
export const parseDraftKey = (key: string): DraftTarget | null => {
  const target = core().draftTarget(key)
  return target ? answer<DraftTarget>(target) : null
}

// Decode cards with the composer codec. The core refuses malformed stored messages,
// including any row whose attachments or target cannot be read in full.
export const readScheduled = (x: unknown): ScheduledRecord | null => {
  if (!isRecord(x)) return null
  const {
    id,
    key,
    body,
    reply,
    quiet,
    att,
    emb,
    at,
    next,
    created,
    state,
    claim,
    claimedAt,
    error,
  } = x
  const cards = readEmbeds(emb)
  if (emb !== undefined && (!Array.isArray(emb) || cards.length !== emb.length)) return null
  const row = core().readScheduled(
    storedText({
      id,
      key,
      body,
      reply,
      quiet,
      att,
      emb: cards,
      at,
      next,
      created,
      state,
      claim,
      claimedAt,
      error,
    })
  )
  return row ? answer<ScheduledRecord>(row) : null
}

type Action =
  | { op: 'edit'; body: string }
  | { op: 'removeReply' | 'missed' }
  | { op: 'reschedule'; at: number }
  | { op: 'claim'; claim: string; now: number; forced: boolean }
  | {
      op: 'refused'
      forced: boolean
      now: number
      error: string
      waitMs?: number
      note: string
      slowError: string
      maxMs: number
    }

const transition = (row: ScheduledRecord, action: Action) =>
  answer<ScheduledRecord | null>(
    core().changeScheduled(JSON.stringify(row), JSON.stringify(action))
  )

// Why a message can't be scheduled as given.
export class ScheduleError extends Error {}

export interface ScheduleDeps {
  db: P2pDatabase
  clock?: Clock
  // Sends `body` to the place of draft key `key` now (`quiet`: its reply pings nobody): the
  // event id, or throws why not.
  post: (
    key: string,
    body: string,
    reply?: string,
    att?: Attachment[],
    emb?: RichEmbed[],
    quiet?: boolean
  ) => Promise<string>
  // Whether our own message `body` reached `key` at or after `since`: a send a closed tab cut off.
  sentSince: (key: string, body: string, since: number, emb?: RichEmbed[]) => Promise<boolean>
  // The rows changed.
  onChange: () => void
}

// The schedule of one identity on this device. Only the tab that runs the node starts one.
export class DeviceSchedule {
  private readonly clock: Clock
  private rows: ScheduledRecord[] = []
  private timer: unknown = null
  private every: unknown = null
  private queue: Promise<unknown> = Promise.resolve()
  private stopped = true
  // A post succeeded but its local claim still needs clearing.
  private readonly posted = new Map<string, string>()
  // Every read and write of the store goes through it.
  private readonly store: ScheduledRows

  constructor(private readonly deps: ScheduleDeps) {
    this.clock = deps.clock ?? realClock
    this.store = new ScheduledRows(deps.db)
  }

  // A cut-off send is found among our messages or asks again; then the due rows go.
  async start() {
    this.stopped = false
    await this.serial(async () => {
      await this.recover()
      await this.refresh()
    })
    this.tick()
    this.poke()
  }

  // No new sends; resolves once the one in flight settled.
  async stop() {
    this.stopped = true
    this.clock.clear(this.timer)
    this.clock.clear(this.every)
    this.timer = this.every = null
    await this.queue.catch(() => {})
  }

  list(): ScheduledRecord[] {
    return this.posted.size
      ? this.rows.filter(r => !r.claim || this.posted.get(r.id) !== r.claim)
      : this.rows
  }

  // Looks at the due rows soon (a wake, the tab shown, back online).
  poke() {
    if (!this.stopped) void this.serial(() => this.check())
  }

  async add(
    key: string,
    m: {
      body: string
      reply?: string
      quiet?: boolean
      at: number
      att?: Attachment[]
      emb?: RichEmbed[]
    }
  ) {
    if (!parseDraftKey(key)) throw new ScheduleError('Not available here')
    const problem = scheduleProblem(m.at, this.clock.now())
    if (problem) throw new ScheduleError(problem)
    const att = m.att ?? []
    const emb = m.emb ?? []
    const invalid = embedsProblem(emb)
    if (invalid) throw new ScheduleError(invalid)
    this.checkBody(m.body, att.length > 0 || emb.length > 0)
    const row: ScheduledRecord = {
      id: b64u(randomBytes(SCHEDULED_ID_LEN)),
      key,
      body: m.body,
      ...(m.reply && isEventId(m.reply) ? { reply: m.reply } : {}),
      ...(m.reply && isEventId(m.reply) && m.quiet ? { quiet: true as const } : {}),
      ...(att.length ? { att } : {}),
      ...(emb.length ? { emb } : {}),
      at: m.at,
      next: m.at,
      created: this.clock.now(),
      state: 'waiting',
    }
    await this.serial(async () => {
      await this.store.put(row)
      await this.refresh()
    })
    return row
  }

  // A draft with files or cards may keep blank text.
  async edit(id: string, body: string) {
    if (bodyTooLong(body)) throw new ScheduleError(TOO_LONG_TEXT)
    const done = await this.change(id, r => transition(r, { op: 'edit', body }))
    if (!done && !body.trim()) throw new ScheduleError('Type a message first')
    return done
  }

  removeReply(id: string) {
    return this.change(id, r => transition(r, { op: 'removeReply' }))
  }

  // A failed or missed one waits again.
  reschedule(id: string, at: number) {
    const problem = scheduleProblem(at, this.clock.now())
    if (problem) throw new ScheduleError(problem)
    return this.change(id, r => transition(r, { op: 'reschedule', at }))
  }

  remove(id: string) {
    return this.serial(async () => {
      const r = await this.store.get(id)
      if (r?.state !== 'sending') await this.store.delete(id)
      await this.refresh()
    })
  }

  // Sends it now (Send, Retry): null once sent, else why not. Refused, a waiting one stays as
  // it was and a failed or missed one takes the reason.
  sendNow(id: string): Promise<string | null> {
    return this.serial(() => this.sendRow(id, true))
  }

  private checkBody(body: string, carriesContent: boolean) {
    if (!body.trim() && !carriesContent) throw new ScheduleError('Type a message first')
    if (bodyTooLong(body)) throw new ScheduleError(TOO_LONG_TEXT)
  }

  private serial<T>(fn: () => Promise<T>): Promise<T> {
    const run = this.queue.then(fn, fn)
    this.queue = run.catch(() => {})
    return run
  }

  private async change(id: string, fn: (r: ScheduledRecord) => ScheduledRecord | null) {
    return this.serial(async () => {
      const r = await this.store.get(id)
      const next = r ? fn(r) : null
      if (next) await this.store.put(next)
      await this.refresh()
      return next !== null
    })
  }

  private async refresh(postedId?: string) {
    try {
      this.rows = await this.store.all()
    } catch (error) {
      if (!postedId) throw error
      this.rows = this.rows.filter(r => r.id !== postedId)
    }
    this.arm()
    this.deps.onChange()
  }

  private arm() {
    this.clock.clear(this.timer)
    this.timer = null
    if (this.stopped) return
    const wait = core().scheduledWake(
      JSON.stringify(this.rows.map(r => [r.state, r.next])),
      this.clock.now()
    )
    if (wait === undefined) return
    this.timer = this.clock.set(() => this.poke(), wait)
  }

  private tick() {
    this.clock.clear(this.every)
    if (this.stopped) return
    this.every = this.clock.set(() => {
      this.poke()
      this.tick()
    }, CHECK_MS)
  }

  private async recover() {
    for (const r of await this.store.all()) {
      if (r.state !== 'sending') continue
      const sent = await this.deps
        .sentSince(r.key, r.body, r.claimedAt ?? r.created, r.emb)
        .catch(() => false)
      if (sent) await this.store.delete(r.id)
      else await this.store.put(transition(r, { op: 'missed' })!)
    }
    await this.store.reseal()
  }

  private async check() {
    if (this.stopped) return
    const pending = this.posted.size
    for (const [id, claim] of this.posted) await this.removePosted(id, claim)
    const now = this.clock.now()
    await this.store.reseal()
    const due = await this.store.due(now)
    // A row that left the store, or stopped opening, leaves the list too.
    let changed =
      pending !== this.posted.size || due.length !== this.rows.filter(r => r.next <= now).length
    for (const r of due) {
      if (this.stopped) break
      const action = core().scheduledDue(r.state, r.next, this.clock.now(), MISSED_MS)
      if (!action) continue
      if (action === 'missed') {
        await this.store.put(transition(r, { op: 'missed' })!)
        changed = true
        continue
      }
      await this.sendRow(r.id, false)
    }
    if (changed) await this.refresh()
    else this.arm()
  }

  // Claims row `id`, sends it through the normal send path and settles it.
  private async sendRow(id: string, forced: boolean): Promise<string | null> {
    const claim = b64u(randomBytes(SCHEDULED_ID_LEN))
    const at = this.clock.now()
    const r = await this.store.get(id)
    const claimed = r ? transition(r, { op: 'claim', claim, now: at, forced }) : null
    if (!claimed || !r) return r?.state === 'sending' ? 'It is being sent' : null
    await this.store.put(claimed)
    try {
      await this.deps.post(r.key, r.body, r.reply, r.att, r.emb, r.quiet)
    } catch (e) {
      const now = this.clock.now()
      const next = transition(r, {
        op: 'refused',
        forced,
        now,
        error: e instanceof DmError || e instanceof ServerError ? e.message : SEND_FAILED,
        waitMs: e instanceof SlowModeError ? e.waitMs : undefined,
        maxMs: DEFER_MAX_MS,
        note: WAITING_SLOW,
        slowError: SLOW_FAILED,
      })
      await this.settle(id, claim, next)
      await this.refresh()
      return e instanceof Error ? e.message : SEND_FAILED
    }
    await this.removePosted(id, claim)
    await this.refresh(id)
    return null
  }

  private async removePosted(id: string, claim: string) {
    try {
      await this.settle(id, claim, null)
      this.posted.delete(id)
    } catch {
      this.posted.set(id, claim)
    }
  }

  // Deletes a sent row or writes `next`, while the claim is ours.
  private async settle(id: string, claim: string, next: ScheduledRecord | null) {
    const r = await this.store.get(id)
    if (r?.claim !== claim) return
    if (next) await this.store.put(next)
    else await this.store.delete(id)
  }
}
