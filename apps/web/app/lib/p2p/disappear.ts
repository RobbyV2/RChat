import type { EventRecord } from './db'
import { core } from './core_load'

// A timed delivery keeps only a receipt, so a restart cannot recreate it from
// the original channel. No sender name, source address, text or media goes in it.
export const copyReceipt = (follow: string, original: string) =>
  core().copyReceipt(follow, original)

// A future clock cannot buy more time. A late delivery gets the remainder only.
export const expiresMs = (sent: number, received: number, seconds: unknown) =>
  typeof seconds === 'number' ? core().expiresMs(sent, received, seconds) : undefined

export const expired = (r: Pick<EventRecord, 'disappearAt' | 'expired'>, now: number) =>
  core().historyExpired(r.disappearAt, r.expired === true, now)

// An edit, poll action or reaction goes with the post, a reply with its thread root.
export function shorten(r: Pick<EventRecord, 'disappearAt'>, until: number | undefined) {
  const end = core().historyShorten(r.disappearAt, until)
  if (end === undefined) return false
  r.disappearAt = end
  return true
}

// Out-of-order backfill may deliver a reply before its root, or an edit before
// either one. Until the dependency is known, keep it out of durable side effects.
// Follow at most two edges, regardless of what the sender put on the wire.
export async function mayKeepCopy(
  rec: EventRecord,
  get: (id: string) => Promise<EventRecord | undefined>
) {
  let row = rec
  let relation: 'event' | 'target' | 'thread' = 'event'
  for (;;) {
    const step = core().historyCopyStep(
      relation,
      row.room === rec.room,
      row.disappearAt !== undefined,
      !!row.expired,
      row.type === 'fedit',
      !!row.target,
      !!row.thread
    )
    if (step === 'keep' || step === 'omit') return step === 'keep'
    const id = row[step]
    const next = id && (await get(id))
    if (!next) return false
    relation = step
    row = next
  }
}
