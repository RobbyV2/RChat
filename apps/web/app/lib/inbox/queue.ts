import type { Cancel, Time } from '../clock'
import type { InboxEntry } from '../inbox'
import type { PluginReceipt } from '../plugins/inbox'
import type { Secret } from '../secret'
import type { Effect } from './mailbox'
import { fold, LIMITS, type JobAction } from './program'

// A receipt says which event to fetch again. Never retain a message, file, raw record,
// destination URL, plugin callback or account credential in the review list.
export interface Proposal {
  key: string
  adapter: string
  conversation: string
  message?: string
  edit?: string
  identity: string
  label: string
  inThread: boolean
  actor: InboxEntry['actor']
  where: InboxEntry['where']
  kind: InboxEntry['kind']
  rule: string
  name: string
  action: JobAction
  plugin: PluginReceipt | null
  protection: string | null
}
// Issued when an event is observed, before a read, lock acquisition or queue review.
export interface ArrivalStamp {
  sequence: number
  elapsed: number
  wall: number
}
export interface Job extends Proposal {
  id: number
  expires: number
  wallExpiry: number
}
export interface Grant {
  job: Job
  origin: string | null
  expires: number
  wallExpiry: number
  through: number
  remaining: number
}
export type Result = 'sent' | 'done' | 'skipped' | 'expired' | 'failed' | 'limited' | 'cancelled'
export interface Activity {
  id: number
  name: string
  kind: JobAction['kind']
  result: Result
}
export interface QueueState {
  pending: readonly Job[]
  running: number | null
  grants: readonly Grant[]
  recent: readonly Activity[]
  missed: number
}
export interface Approval {
  repeat: boolean
  url?: Secret
}

export interface QueueIO {
  origin(url: Secret): string | null
  deliver(
    job: Job,
    url: Secret | undefined,
    signal: AbortSignal,
    current: () => boolean
  ): Promise<'sent' | 'failed' | 'skipped'>
}

export function proposal(
  e: InboxEntry,
  effect: Effect,
  identity: string,
  protection: string | null,
  plugin: PluginReceipt | null,
  label = identity
): Proposal | null {
  if (!identity || !e.unread || e.actor.username === identity || !e.conversation || e.automated)
    return null
  const { action, rule } = effect
  if (action.kind === 'send' && (!protection || e.where.kind === 'friends')) return null
  if (action.kind === 'plugin' && plugin?.id !== action.value) return null
  return {
    key: e.key,
    adapter: e.adapter,
    conversation: e.conversation,
    identity,
    label,
    inThread: !!e.inThread,
    message: e.message,
    edit: e.edit,
    actor: {
      username: e.actor.username,
      display_name: e.actor.display_name,
      avatar_kind: 'identicon',
      avatar_color: null,
      avatar_image: null,
    },
    where: e.where,
    kind: e.kind,
    rule: rule.id,
    name: rule.name,
    action: { ...action },
    plugin,
    protection: action.kind === 'send' ? protection : null,
  }
}

// Compare names as well as immutable IDs. A rename should ask again. Changes to rule text,
// ordering or enablement revoke the queue synchronously at the account boundary.
export const sameScope = (a: Proposal, b: Proposal) =>
  a.rule === b.rule &&
  a.adapter === b.adapter &&
  a.identity === b.identity &&
  a.label === b.label &&
  a.inThread === b.inThread &&
  a.conversation === b.conversation &&
  a.actor.username === b.actor.username &&
  a.actor.display_name === b.actor.display_name &&
  a.kind === b.kind &&
  a.plugin === b.plugin &&
  a.protection === b.protection &&
  a.action.once === b.action.once &&
  a.action.kind === b.action.kind &&
  a.action.value === b.action.value &&
  JSON.stringify(a.where) === JSON.stringify(b.where)

export const repeatable = (job: Proposal) =>
  (job.action.kind === 'send' || job.action.kind === 'webhook') &&
  (job.kind === 'mention' || job.kind === 'reply')

const empty = (): QueueState => ({ pending: [], running: null, grants: [], recent: [], missed: 0 })

const effectKey = (job: Proposal) =>
  JSON.stringify([job.adapter, job.identity, job.key, job.action.kind, fold(job.action.value)])
const destination = (job: Proposal) =>
  job.action.kind === 'send'
    ? JSON.stringify([job.adapter, job.identity, job.conversation])
    : job.action.kind + '/' + job.action.value

const MAX_SEEN = 1024
const DELIVERY_MS = 15_000

// Queue snapshots are shared between components. Grants and the facts an approval covers
// cannot be changed by a caller keeping a reference to a proposal or an older snapshot.
function immutable(state: QueueState) {
  for (const list of [state.pending, state.grants, state.recent]) {
    list.forEach(item => Object.freeze(item))
    Object.freeze(list)
  }
  return Object.freeze(state)
}

export function createQueue(time: Time, io: QueueIO) {
  let snapshot = immutable(empty())
  let serial = 0
  let sequence = 0
  const stamp = (): ArrivalStamp => ({
    sequence: ++sequence,
    elapsed: time.elapsed(),
    wall: time.now(),
  })
  // The monotonic clock may pause during sleep. Neither sleep nor setting the device clock
  // back extends a review or a permission.
  const remaining = (item: Pick<Job, 'expires' | 'wallExpiry'>) =>
    Math.min(item.expires - time.elapsed(), item.wallExpiry - time.now())
  const valid = (item: Pick<Job, 'expires' | 'wallExpiry'>) => remaining(item) > 0
  let wake: Cancel | undefined
  let active: { controller: AbortController; grant?: number } | null = null
  const urls = new Map<number, Secret>()
  const seen = new Map<string, number>()
  const recent: { at: number; destination: string }[] = []
  const listeners = new Set<() => void>()
  const publish = (update: Partial<QueueState>) => {
    snapshot = immutable({ ...snapshot, ...update })
    for (const changed of [...listeners]) changed()
  }
  const note = (job: Job, result: Result) => {
    const activity: Activity = { id: job.id, name: job.name, kind: job.action.kind, result }
    publish({
      pending: snapshot.pending.filter(p => p.id !== job.id),
      recent: [activity, ...snapshot.recent].slice(0, LIMITS.recent),
    })
  }
  const missed = () => {
    if (snapshot.missed < 999) publish({ missed: snapshot.missed + 1 })
  }
  const revoke = (id: number) => {
    urls.delete(id)
    if (active?.grant === id) active.controller.abort()
    publish({ grants: snapshot.grants.filter(g => g.job.id !== id) })
  }
  const expire = () => {
    const now = time.elapsed()
    for (const [key, until] of seen) if (until <= now) seen.delete(key)
    for (const g of snapshot.grants) if (!valid(g)) revoke(g.job.id)
    for (const job of snapshot.pending) {
      if (valid(job)) continue
      if (job.id === snapshot.running) active?.controller.abort()
      else note(job, 'expired')
    }
  }
  const schedule = () => {
    wake?.()
    const times = [
      ...snapshot.pending.filter(p => p.id !== snapshot.running).map(remaining),
      ...snapshot.grants.map(remaining),
    ]
    wake = times.length
      ? time.after(Math.max(1, Math.min(...times)), () => {
          expire()
          schedule()
        })
      : undefined
  }
  const findGrant = (job: Job) =>
    snapshot.grants.find(g => g.remaining > 0 && valid(g) && sameScope(g.job, job))
  const canGrant = (job: Job) =>
    repeatable(job) && (snapshot.grants.length < LIMITS.grants || !!findGrant(job))

  // The review button and the final admission decision use the same monotonic deadlines.
  // A local task has no effect outside this queue and needs no delivery slot.
  const retryAt = (job: Job, automatic = false) => {
    if (job.action.kind === 'queue') return null
    const target = destination(job)
    const now = time.elapsed()
    let until = recent.length >= LIMITS.minute ? recent[0].at + 60_000 : 0
    for (const attempt of recent) {
      if (attempt.destination === target)
        until = Math.max(until, attempt.at + (automatic ? 60_000 : 5000))
    }
    return until > now ? until : null
  }

  async function run(job: Job, approval: Approval, granted?: Grant) {
    if (active || !snapshot.pending.includes(job) || job.action.kind === 'queue') return
    if (!valid(job)) return note(job, 'expired')
    const { url, repeat } = approval
    if (repeat && !canGrant(job)) return
    const origin = url ? io.origin(url) : null
    if (job.action.kind === 'webhook' ? !origin : !!url) return
    if (granted && (granted.origin !== origin || findGrant(job) !== granted)) return
    // Never replay a storm later. Keep deliberate reviews pending for a fresh click.
    if (retryAt(job, !!granted) !== null) {
      if (granted) note(job, 'limited')
      return
    }
    // An explicit review replaces a previous permission for the same rule and destination.
    // In particular, a one-off webhook must not leave a different secret URL armed.
    const previous = granted ? undefined : findGrant(job)
    if (previous) revoke(previous.job.id)
    const at = time.elapsed()
    while (recent.length && at - recent[0].at >= 60_000) recent.shift()
    recent.push({ at, destination: destination(job) })
    const controller = new AbortController()
    const { signal } = controller
    const current = { controller, grant: granted?.job.id }
    active = current
    const deadline = time.now() + DELIVERY_MS
    const authorized = () =>
      active === current &&
      !signal.aborted &&
      valid(job) &&
      time.now() < deadline &&
      time.elapsed() - at < DELIVERY_MS &&
      (!granted || findGrant(job) === granted)
    const stop = time.after(Math.min(DELIVERY_MS, remaining(job)), () => controller.abort())
    publish({ running: job.id })
    let result: Result = 'failed'
    try {
      // Uncooperative endpoints must not hold up later reviews. An aborted delivery is never
      // retried, including when a message has already been handed to the normal outbox.
      const cancelled = new Promise<'cancelled'>(resolve => {
        if (signal.aborted) resolve('cancelled')
        else signal.addEventListener('abort', () => resolve('cancelled'), { once: true })
      })
      if (!authorized()) result = 'cancelled'
      else result = await Promise.race([io.deliver(job, url, signal, authorized), cancelled])
    } catch {
      result = 'failed'
    } finally {
      stop()
      if (active === current) {
        if (!authorized()) result = 'cancelled'
        active = null
        if (granted) {
          if (result !== 'sent' || granted.remaining <= 1) revoke(granted.job.id)
          else
            publish({
              grants: snapshot.grants.map(g =>
                g === granted ? { ...g, remaining: g.remaining - 1 } : g
              ),
            })
        } else if (result === 'sent' && repeat && canGrant(job)) {
          if (url) urls.set(job.id, url)
          publish({
            grants: [
              ...snapshot.grants,
              {
                job,
                origin,
                expires: time.elapsed() + LIMITS.grantMs,
                wallExpiry: time.now() + LIMITS.grantMs,
                through: sequence,
                remaining: LIMITS.grantUses,
              },
            ],
          })
        }
        note(job, result)
        publish({ running: null })
        schedule()
      }
    }
  }

  const offer = (p: Proposal, noticed = stamp()) => {
    expire()
    const key = effectKey(p)
    if (seen.has(key)) return
    if (seen.size >= MAX_SEEN) return missed()
    seen.set(key, time.elapsed() + LIMITS.reviewMs)
    if (
      p.action.kind === 'queue' &&
      snapshot.pending.some(
        j => j.action.kind === 'queue' && fold(j.action.value) === fold(p.action.value)
      )
    )
      return
    if (p.action.once && snapshot.pending.some(j => sameScope(j, p))) return
    if (snapshot.pending.length >= LIMITS.pending) return missed()
    const job = Object.freeze({
      ...p,
      id: ++serial,
      actor: Object.freeze({ ...p.actor }),
      where: Object.freeze({ ...p.where }),
      action: Object.freeze({ ...p.action }),
      expires: noticed.elapsed + LIMITS.reviewMs,
      wallExpiry: noticed.wall + LIMITS.reviewMs,
    })
    if (!valid(job)) return note(job, 'expired')
    publish({ pending: [...snapshot.pending, job] })
    schedule()
    const grant = findGrant(job)
    // A grant only covers future arrivals. Concurrent or already pending jobs stay for review.
    if (grant && !active && noticed.sequence > grant.through)
      void run(job, { repeat: false, url: urls.get(grant.job.id) }, grant)
  }

  return {
    get: () => snapshot,
    subscribe: (changed: () => void) => {
      listeners.add(changed)
      return () => {
        listeners.delete(changed)
      }
    },
    stamp,
    valid,
    remaining,
    canGrant,
    retryAt: (job: Job) => retryAt(job),
    offer,
    missed,
    expire,
    approve(id: number, approval: Approval) {
      expire()
      const job = snapshot.pending.find(j => j.id === id)
      if (!job || active) return
      if (job.action.kind === 'queue') note(job, 'done')
      else return run(job, approval)
    },
    dismiss(id: number) {
      const job = snapshot.pending.find(j => j.id === id)
      if (!job) return
      if (snapshot.running === id) active?.controller.abort()
      else note(job, 'skipped')
      schedule()
    },
    revoke,
    clearActivity: () => publish({ recent: [], missed: 0 }),
    reset(sessionEnded = false) {
      const current = active
      active = null
      current?.controller.abort()
      urls.clear()
      if (sessionEnded) {
        seen.clear()
        recent.length = 0
      }
      wake?.()
      wake = undefined
      publish(empty())
    },
  }
}
