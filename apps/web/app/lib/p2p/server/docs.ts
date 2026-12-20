import { ready } from '../../automation'
import { isRecord } from '../../bytes'
import { rulesOf } from '../acl/rules'
import { type DocEvent, type Docs, resolveDocs } from '../automation_docs'
import { serverWire, type EventRecord } from '../db'
import { expired } from '../disappear'
import { isOwner, managesAutomationsIn } from '../state'
import type { ServerCtx } from './context'
import { orderedDeps } from './chain_order'

// The signed automation and onboarding docs of a room (content events no other kind reads).
export const DOC_KINDS = ['auto', 'onb'] as const
export type DocKind = (typeof DOC_KINDS)[number]

// This is a signed member preference. It is kept in the same public channel as the other
// server documents so devices using joined history receive it with the room's state.
export const LEADERBOARD_HIDDEN_KIND = 'leaderboard_hidden'

export const isDocKind = (t: string): t is DocKind => (DOC_KINDS as readonly string[]).includes(t)

async function docRecords(cx: ServerCtx, room: string): Promise<EventRecord[]> {
  const of = (kind: DocKind) =>
    cx.db.getAllFromIndex(
      'events',
      'room_type_sort',
      IDBKeyRange.bound([room, kind, ''], [room, kind, '￿'])
    )
  return (await Promise.all(DOC_KINDS.map(of)))
    .flat()
    .filter(r => r.layer === 'c' && !r.redacted && !r.purged && !r.unreadable)
}

const docEvent = async (cx: ServerCtx, r: EventRecord): Promise<DocEvent> => {
  const w = serverWire(r)
  return {
    id: r.id,
    deps: await orderedDeps(cx, r, DOC_KINDS),
    author: r.sender,
    kind: r.type,
    content: w.c,
    ...(r.chan ? { channel: r.chan } : {}),
  }
}

// The docs that apply in a room by its current state: authors must manage automations now.
export async function roomDocs(cx: ServerCtx, room: string): Promise<Docs> {
  const recs = await docRecords(cx, room)
  await ready()
  const s = cx.sumOf(room)
  const events = await Promise.all(recs.map(r => docEvent(cx, r)))
  return resolveDocs(
    events,
    ik => managesAutomationsIn(s, ik),
    ik => isOwner(s, ik),
    rulesOf(s.rules)
  )
}

// The events of the docs that apply. A device without the shared rules serves none of them.
export async function liveDocIds(cx: ServerCtx, room: string): Promise<Set<string>> {
  const docs = await roomDocs(cx, room).catch(() => null)
  if (!docs) return new Set()
  return new Set([
    ...docs.autos.map(a => a.event),
    ...Object.values(docs.onboarding).map(h => h.event),
  ])
}

// Live preferences use the authenticated sender and the last valid event in room sort order.
// A peer cannot choose whose preference it updates or make a private document public.
export async function leaderboardPreferences(cx: ServerCtx, room: string) {
  const available = await cx.db.getAllFromIndex(
    'events',
    'room_type_sort',
    IDBKeyRange.bound([room, LEADERBOARD_HIDDEN_KIND, ''], [room, LEADERBOARD_HIDDEN_KIND, '￿'])
  )
  const recs = available.filter(
    r =>
      r.layer === 'c' &&
      !r.redacted &&
      !r.purged &&
      !r.unreadable &&
      !r.imp &&
      !expired(r, cx.clock.now())
  )
  const prefs = new Map<string, { hidden: boolean; id: string }>()
  if (!recs.length) return prefs
  const shown = await cx.host.display(
    room,
    recs.map(r => r.id)
  )
  for (const [i, rec] of recs.entries()) {
    if (!shown[i] || shown[i].hidden || shown[i].guest) continue
    const c = serverWire(rec).c
    if (
      isRecord(c) &&
      c.v === 1 &&
      typeof c.hidden === 'boolean' &&
      typeof c.ch === 'string' &&
      c.ch === rec.chan &&
      Object.keys(c).every(k => k === 'v' || k === 'hidden' || k === 'ch')
    )
      prefs.set(rec.sender, { hidden: c.hidden, id: rec.id })
  }
  return prefs
}
