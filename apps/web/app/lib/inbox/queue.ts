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
export interface Job extends Proposal {
  id: number
  expires: number
}
export interface Grant {
  job: Job
  origin: string | null
  expires: number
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
  deliver(job: Job, url: Secret | undefined, signal: AbortSignal): Promise<'sent' | 'failed' | 'skipped'>
}

export function proposal(
  e: InboxEntry,
  effect: Effect,
  identity: string,
  protection: string | null,
  plugin: PluginReceipt | null,
  label = identity
): Proposal | null {
  if (!identity || !e.unread || e.actor.username === identity || !e.conversation || e.automated) return null
  const { action, rule } = effect
  if (action.kind === 'send' && (!protection || e.where.kind === 'friends')) return null
  if (action.kind === 'plugin' && plugin?.id !== action.value) return null
  return {
    key: e.key, adapter: e.adapter, conversation: e.conversation, identity, label, inThread: !!e.inThread,
    actor: e.actor, where: e.where, kind: e.kind, rule: rule.id, name: rule.name,
    action: { ...action }, plugin, protection: action.kind === 'send' ? protection : null,
  }
}

// Compare names as well as immutable IDs. A rename should ask again. Changes to rule text,
// ordering or enablement revoke the queue synchronously at the account boundary.
export const sameScope = (a: Proposal, b: Proposal) =>
  a.rule === b.rule && a.adapter === b.adapter && a.identity === b.identity && a.label === b.label && a.inThread === b.inThread &&
  a.conversation === b.conversation && a.actor.username === b.actor.username &&
  a.actor.display_name === b.actor.display_name && a.kind === b.kind && a.plugin === b.plugin &&
  a.protection === b.protection && a.action.kind === b.action.kind && a.action.value === b.action.value &&
  JSON.stringify(a.where) === JSON.stringify(b.where)

export const repeatable = (job: Proposal) =>
  (job.action.kind === 'send' || job.action.kind === 'webhook') &&
  (job.kind === 'mention' || job.kind === 'reply')

const empty = (): QueueState => ({ pending: [], running: null, grants: [], recent: [], missed: 0 })

const effectKey = (job: Proposal) =>
  JSON.stringify([job.adapter, job.identity, job.key, job.action.kind, fold(job.action.value)])
const destination = (job: Proposal) => job.action.kind === 'send'
  ? JSON.stringify([job.adapter, job.identity, job.conversation])
  : job.action.kind + '/' + job.action.value

const MAX_SEEN = 1024
const MAX_GRANTS = 8
const DELIVERY_MS = 15_000

export function createQueue(time: Time, io: QueueIO) {
  let snapshot = empty()
  let serial = 0
  let wake: Cancel | undefined
  let active: { controller: AbortController; grant?: number } | null = null
  const urls = new Map<number, Secret>()
  const seen = new Map<string, number>()
  const recent: { at: number; destination: string }[] = []
  const listeners = new Set<() => void>()
  const publish = (update: Partial<QueueState>) => {
    snapshot = { ...snapshot, ...update }
    for (const changed of [...listeners]) changed()
  }
  const note = (job: Job, result: Result) => {
    const activity: Activity = { id: job.id, name: job.name, kind: job.action.kind, result }
    publish({
      pending: snapshot.pending.filter(p => p.id !== job.id),
      recent: [activity, ...snapshot.recent].slice(0, LIMITS.recent),
    })
  }
  const missed = () => publish({ missed: Math.min(999, snapshot.missed + 1) })
  const revoke = (id: number) => {
    urls.delete(id)
    if (active?.grant === id) active.controller.abort()
    publish({ grants: snapshot.grants.filter(g => g.job.id !== id) })
  }
  const expire = () => {
    const now = time.elapsed()
    for (const [key, until] of seen) if (until <= now) seen.delete(key)
    for (const g of snapshot.grants) if (g.expires <= now) revoke(g.job.id)
    for (const job of snapshot.pending) {
      if (job.expires > now) continue
      if (job.id === snapshot.running) active?.controller.abort()
      else note(job, 'expired')
    }
  }
  const schedule = () => {
    wake?.()
    const times = [
      ...snapshot.pending.filter(p => p.id !== snapshot.running).map(p => p.expires),
      ...snapshot.grants.map(g => g.expires),
    ]
    wake = times.length ? time.after(Math.max(1, Math.min(...times) - time.elapsed()), () => {
      expire()
      schedule()
    }) : undefined
  }
  const findGrant = (job: Job) => snapshot.grants.find(g =>
    g.remaining > 0 && g.expires > time.elapsed() && sameScope(g.job, job))

  async function run(job: Job, approval: Approval, granted?: Grant) {
    if (active || !snapshot.pending.includes(job) || job.action.kind === 'queue') return
    if (job.expires <= time.elapsed()) return note(job, 'expired')
    const { url } = approval
    const origin = url ? io.origin(url) : null
    if (job.action.kind === 'webhook' ? !origin : !!url) return
    if (granted && (granted.origin !== origin || findGrant(job) !== granted)) return
    const at = time.elapsed()
    while (recent.length && at - recent[0].at >= 60_000) recent.shift()
    const target = destination(job)
    // Never defer a storm to be replayed later. Count failed attempts too.
    if (recent.length >= LIMITS.minute ||
        recent.some(r => r.destination === target && at - r.at < (granted ? 60_000 : 5_000))) {
      note(job, 'limited')
      return
    }
    recent.push({ at, destination: target })
    const controller = new AbortController()
    const { signal } = controller
    const current = { controller, grant: granted?.job.id }
    active = current
    const stop = time.after(Math.min(DELIVERY_MS, job.expires - at), () => controller.abort())
    publish({ running: job.id })
    let result: Result = 'failed'
    try {
      // Uncooperative endpoints must not hold up later reviews. An aborted delivery is never
      // retried, including when a message has already been handed to the normal outbox.
      const cancelled = new Promise<'cancelled'>(resolve => {
        if (signal.aborted) resolve('cancelled')
        else signal.addEventListener('abort', () => resolve('cancelled'), { once: true })
      })
      if (signal.aborted) result = 'cancelled'
      else result = await Promise.race([io.deliver(job, url, signal), cancelled])
    } catch {
      result = 'failed'
    } finally {
      stop()
      if (active === current) {
        active = null
        if (signal.aborted) result = 'cancelled'
        if (granted) {
          if (result !== 'sent' || granted.remaining <= 1) revoke(granted.job.id)
          else publish({ grants: snapshot.grants.map(g => g === granted ? { ...g, remaining: g.remaining - 1 } : g) })
        } else if (result === 'sent' && approval.repeat && repeatable(job) && snapshot.grants.length < MAX_GRANTS) {
          const prior = findGrant(job)
          if (prior) revoke(prior.job.id)
          if (url) urls.set(job.id, url)
          publish({ grants: [...snapshot.grants, {
            job, origin, expires: time.elapsed() + LIMITS.grantMs, remaining: LIMITS.grantUses,
          }] })
        }
        note(job, result)
        publish({ running: null })
        schedule()
      }
    }
  }

  const offer = (p: Proposal) => {
    expire()
    const key = effectKey(p)
    if (seen.has(key)) return
    if (seen.size >= MAX_SEEN) return missed()
    seen.set(key, time.elapsed() + LIMITS.reviewMs)
    if (p.action.kind === 'queue' && snapshot.pending.some(j =>
      j.action.kind === 'queue' && fold(j.action.value) === fold(p.action.value))) return
    if (snapshot.pending.length >= LIMITS.pending) return missed()
    const job = { ...p, id: ++serial, expires: time.elapsed() + LIMITS.reviewMs }
    publish({ pending: [...snapshot.pending, job] })
    schedule()
    const grant = findGrant(job)
    // A grant only covers future arrivals. Concurrent or already pending jobs stay for review.
    if (grant && !active) void run(job, { repeat: false, url: urls.get(grant.job.id) }, grant)
  }

  return {
    get: () => snapshot,
    subscribe: (changed: () => void) => {
      listeners.add(changed)
      return () => { listeners.delete(changed) }
    },
    offer,
    missed,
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
