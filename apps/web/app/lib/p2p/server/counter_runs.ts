import { counterHistory, localTime, type CounterValues } from '../../automation'
import { isRecord } from '../../bytes'
import { autoPaused, lockedDoc, type Docs } from '../automation_docs'
import type { EventRecord } from '../db'
import type { ServerCtx } from './context'
import { durableEvents } from './disappear'
import type { Keyed } from './triggers'

type History = ReturnType<typeof counterHistory>
type Projection = ReturnType<History['derive']>
type Read = (records: EventRecord[]) => Promise<Keyed[]>
const EMPTY: Projection = { values: [], changes: [], before: {} }
const PAGE = 256

const moves = (body: Record<string, unknown>) =>
  body.enabled !== false &&
  Array.isArray(body.actions) &&
  body.actions.some(a => isRecord(a) && (a.type === 'counter_add' || a.type === 'counter_set'))

// Warnings are intrinsic counter events even when no automation writes a counter.
export const hasCounters = (docs: Docs) =>
  docs.autos.some(
    ({ doc: { body } }) =>
      moves(body) ||
      (body.enabled !== false &&
        ((isRecord(body.trigger) && body.trigger.type === 'counter_reached') ||
          JSON.stringify(body.conditions ?? []).includes('"counter"')))
  )

// A projection belongs to this loaded room. Peer records carry only the original facts.
// Out-of-order arrivals, edits to the live docs and changes of membership force a replay.
interface Cache {
  mark: string
  seq: number
  tail: number
  history: History
  batch: string
  result: Promise<Projection>
}

const caches = new WeakMap<ServerCtx, Map<string, Cache>>()

export async function deriveCounters(
  cx: ServerCtx,
  room: string,
  docs: Docs,
  fresh: readonly Keyed[],
  records: readonly EventRecord[],
  read: Read
): Promise<Projection> {
  if (
    !hasCounters(docs) &&
    !(await cx.db.countFromIndex(
      'events',
      'room_type_sort',
      IDBKeyRange.bound([room, 'member_warn', ''], [room, 'member_warn', '\uffff'])
    ))
  )
    return EMPTY
  const s = cx.sumOf(room)
  if (s.rules === null) return EMPTY
  const paused = autoPaused(s.autoState)
  const actions = docs.autos.filter(a => moves(a.doc.body) && (!paused || lockedDoc(a.doc)))
  const mark = JSON.stringify([s.rules, s.count, actions.map(d => d.event)])
  const keys = fresh.map(f => f.key)
  const seq = cx.rooms.get(room)?.lastSeq ?? 0
  const batch = JSON.stringify([seq, keys])
  let rooms = caches.get(cx)
  if (!rooms) {
    rooms = new Map()
    caches.set(cx, rooms)
  }
  const previous = rooms.get(room)
  if (previous?.mark === mark && previous.batch === batch && keys.length) return previous.result
  const append =
    previous?.mark === mark &&
    records.length > 0 &&
    seq === previous.seq + records.length &&
    records.every(
      r =>
        r.seq > previous.seq &&
        !r.redacted &&
        !r.purged &&
        r.type !== 'redact' &&
        r.type !== 'purge' &&
        r.type !== 'edit'
    ) &&
    fresh.every(f => f.event.at > previous.tail)
  const history = append
    ? previous.history
    : counterHistory(
        actions.map(a => a.doc),
        s.rules
      )
  const zones = new Set(
    actions.flatMap(({ doc: { body } }) =>
      JSON.stringify(body.conditions ?? []).includes('"time_window"')
        ? [typeof body.tz === 'string' ? body.tz : 'UTC']
        : []
    )
  )
  const now = Math.floor(cx.clock.now() / 1000)
  const next: Cache = {
    mark,
    seq,
    batch,
    history,
    tail: append ? previous.tail : 0,
    result: Promise.resolve(EMPTY),
  }
  const output: Projection = { values: [], before: {}, changes: [] }
  const consume = (events: Keyed[]) => {
    const facts = events.map(({ key, event }) => {
      next.tail = Math.max(next.tail, event.at)
      const local = Object.fromEntries(
        [...zones].flatMap(zone => {
          const time = localTime(zone, event.at)
          return time ? [[zone, [time.day, time.at]]] : []
        })
      )
      return { key, event, local }
    })
    const page = history.derive(facts, keys, now)
    output.values = page.values
    Object.assign(output.before, page.before)
    output.changes.push(...page.changes)
  }
  next.result = (async () => {
    if (previous) {
      await previous.result.catch(() => {})
      if (!append) previous.history.free()
    }
    if (append) {
      consume([...fresh])
      return output
    }
    let after = ''
    let held: Keyed[] = []
    for (;;) {
      const page = await cx.db.getAllFromIndex(
        'events',
        'room_sort',
        IDBKeyRange.bound([room, after], [room, '\uffff'], true),
        PAGE
      )
      const durable = await durableEvents(
        cx,
        page.filter(r => !r.unreadable && !r.purged && !r.expired && !r.imp)
      )
      held.push(...(await read([...durable])))
      if (page.length < PAGE) {
        consume(held)
        break
      }
      const last = page[page.length - 1]!
      after = last.sortKey
      // Read the whole last second before ordering its events by id.
      const cut = Math.floor(last.effTs / 1000)
      consume(held.filter(e => e.event.at < cut))
      held = held.filter(e => e.event.at >= cut)
    }
    return output
  })()
  rooms.set(room, next)
  try {
    return await next.result
  } catch (error) {
    if (rooms.get(room) === next) {
      rooms.delete(room)
      history.free()
    }
    throw error
  }
}

export const countersFor = (projection: Projection, e: Keyed): CounterValues =>
  projection.before[e.key] ?? projection.values.filter(v => v.target === e.event.member?.name)
