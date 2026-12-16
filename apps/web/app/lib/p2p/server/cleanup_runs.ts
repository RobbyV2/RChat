import * as viewsOps from './views'
import { isRecord } from '../../bytes'
import { canView, mayDelete } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { mayRun, mayRunHere, needsOf, type Standing } from '../automation_runner'
import { serverWire, type EventRecord } from '../db'
import { PURGE_IDS } from '../purge'
import { chanFactsOf, channelOf, permsOf, rankOf, timedOut } from '../state'
import type { ServerCtx } from './context'
import { purge } from './purges'
import type { Carried } from './runner'

// Channel cleanup on a P2P server: the runner of an automation's event deletes the messages of a
// channel it holds that are older than the action's age, outside threads and not pinned, of the
// members the doc's author and the runner may both delete (`mayRun` on each sender), oldest first
// and at most `PURGE_IDS` a run. It signs them as one purge of listed ids that says which doc it
// ran (`via`); every device still decides message by message what the purge's signer may delete.

export interface CleanupAction {
  aid: string
  // The channel it cleans.
  channel: string | null
  ageSeconds: number
}

export const cleanupActions = (body: Record<string, unknown>): CleanupAction[] =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    isRecord(a) && a.type === 'delete_older' && typeof a.aid === 'string'
      ? [
          {
            aid: a.aid,
            channel: typeof a.channel === 'string' ? a.channel : null,
            ageSeconds:
              typeof a.age_seconds === 'number' && Number.isFinite(a.age_seconds)
                ? Math.max(0, a.age_seconds)
                : 0,
          },
        ]
      : []
  )

// One event of a doc, as its runners see it.
export interface CleanupRun {
  s: Summary
  author: string
  me: string
  doc: string
  now: number
}

const standingOf = (s: Summary, ik: string): Standing => ({
  bits: permsOf(s, ik),
  rank: rankOf(s, ik),
})

// Whether the author and this runner may both clean the channel: each holds what it needs, views
// the channel and may delete messages there.
export const mayCarryCleanup = (r: CleanupRun, a: CleanupAction): boolean => {
  const needs = needsOf('delete_older', r.s.rules)
  const ch = a.channel
  if (needs === null || !ch || !channelOf(r.s, ch)) return false
  const facts = chanFactsOf(r.s)
  if (
    ![r.author, r.me].every(
      ik => canView(facts, ik, ch) && mayDelete(facts, ik, ch, timedOut(r.s, ik, r.now))
    )
  )
    return false
  return mayRunHere(standingOf(r.s, r.author), standingOf(r.s, r.me), needs, r.s.rules ?? undefined)
}

// The messages held here that `a` would delete now, oldest first.
export async function cleanupDue(
  cx: ServerCtx,
  room: string,
  r: CleanupRun,
  a: CleanupAction
): Promise<string[]> {
  const ch = a.channel
  const needs = needsOf('delete_older', r.s.rules)
  if (!ch || needs === null || !channelOf(r.s, ch) || !mayCarryCleanup(r, a)) return []
  const cutoff = cx.clock.now() - a.ageSeconds * 1000
  const author = standingOf(r.s, r.author)
  const runner = standingOf(r.s, r.me)
  const rules = r.s.rules ?? undefined
  const may = new Map<string, boolean>()
  const mayDelete = (sender: string) => {
    let ok = may.get(sender)
    if (ok === undefined) {
      ok = mayRun(author, runner, needs, { rank: rankOf(r.s, sender) }, undefined, rules)
      may.set(sender, ok)
    }
    return ok
  }
  const pinned = new Set((await viewsOps.loadPins(cx, room, ch)).map(m => m.id))
  const range = IDBKeyRange.bound([room, ch, ''], [room, ch, '￿'])
  let cursor = await cx.db
    .transaction('events')
    .store.index('room_chan_sort')
    .openCursor(range, 'next')
  const recs: EventRecord[] = []
  let steps = 0
  while (cursor && steps < cx.local.dag.walk && recs.length < PURGE_IDS) {
    const rec = cursor.value
    steps += 1
    if (rec.type === 'msg') {
      if (serverWire(rec).ev.ts > cutoff) break
      if (
        !rec.redacted &&
        !rec.purged &&
        !rec.thread &&
        !pinned.has(rec.id) &&
        mayDelete(rec.sender)
      )
        recs.push(rec)
    }
    cursor = await cursor.continue()
  }
  if (!recs.length) return []
  const shown = await cx.host.display(
    room,
    recs.map(x => x.id)
  )
  return recs.filter((_, i) => shown[i] && !shown[i]!.hidden).map(x => x.id)
}

// Carries out `a` for doc `r.doc` on this device.
export async function carryCleanup(
  cx: ServerCtx,
  room: string,
  r: CleanupRun,
  a: CleanupAction
): Promise<Carried> {
  if (!mayCarryCleanup(r, a)) return 'refused'
  const ids = await cleanupDue(cx, room, r, a)
  if (!ids.length) return 'skipped'
  try {
    await purge(cx, room, a.channel as string, { ids }, r.doc)
  } catch {
    return 'failed'
  }
  return 'done'
}
