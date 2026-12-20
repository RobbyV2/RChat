import { renderTemplate } from '../../automation'
import { isRecord } from '../../bytes'
import { localRows, type MemberEvent } from '../automation_runner'
import { serverWire, type EventRecord } from '../db'
import type { P2pMessage } from '../dm'
import { historyFor } from '../state'
import { assembled, memberRole } from './admission'
import type { ServerCtx } from './context'
import { orderedDeps } from './chain_order'
import { roomDocs } from './docs'
import { readPosts, rendersLocally, varsOf } from './post_runs'
import { systemRow } from './types'
import { cardSlot } from './card_posts'

// What a reader of a P2P server shows of its automations by itself: the welcome and leave
// messages of the docs that every reader renders locally, at the place of the member event that
// sets them off, and the runner posts it believes, collapsed by slot. Nothing is posted or
// signed for the local rows.

const docCount = (cx: ServerCtx, room: string) =>
  cx.db.countFromIndex(
    'events',
    'room_type_sort',
    IDBKeyRange.bound([room, 'auto', ''], [room, 'auto', '￿'])
  )

const LEFT = new Set(['leave', 'kick', 'ban'])

// The welcome and leave rows of channel `ch` between sort keys `lo` and `hi`.
export async function autoRows(
  cx: ServerCtx,
  room: string,
  ch: string,
  lo: string | undefined,
  hi: string | undefined
): Promise<P2pMessage[]> {
  if (!(await docCount(cx, room))) return []
  const docs = await roomDocs(cx, room).catch(() => null)
  if (!docs) return []
  const local = docs.autos.filter(a => !a.doc.gone && rendersLocally(a.doc.body))
  if (!local.length) return []
  const s = cx.sumOf(room)
  const role = memberRole(assembled(docs), s)
  const kinds = [role === null ? 'join' : 'assign', ...LEFT]
  const recs: EventRecord[] = []
  for (const t of kinds)
    recs.push(
      ...(await cx.db.getAllFromIndex(
        'events',
        'room_type_sort',
        IDBKeyRange.bound([room, t, lo ?? ''], [room, t, hi ?? '￿'], !!lo, !!hi)
      ))
    )
  const acl = recs.filter(r => r.aseq !== undefined)
  if (!acl.length) return []
  const ids = acl.map(r => r.id)
  const shown = await cx.host.display(room, ids)
  const counted = await cx.host.counted(room, ids)
  const mine =
    historyFor(s, cx.me) === 'joined'
      ? await cx.host.history(room, cx.me, ids)
      : ids.map(() => true)
  const out: P2pMessage[] = []
  acl.forEach((rec, i) => {
    if (!shown[i] || shown[i]?.hidden || counted[i] === false || !mine[i]) return
    const c = serverWire(rec).c
    const to = isRecord(c) && typeof c.to === 'string' ? c.to : null
    const member = rec.type === 'join' || rec.type === 'leave' ? rec.sender : to
    if (!member) return
    const e: MemberEvent = {
      t: rec.type as MemberEvent['t'],
      member,
      ...(isRecord(c) && typeof c.role === 'string' ? { role: c.role } : {}),
      ...(isRecord(c) && c.gf === true ? { grandfathered: true } : {}),
    }
    const event = { kind: rec.type, at: Math.floor(rec.effTs / 1000), member: { name: member } }
    for (const row of localRows(e, local, {
      memberRole: role,
      render: (t, tz, destination) =>
        renderTemplate(t, varsOf(cx, room, s, event, tz, destination)),
    })) {
      if (row.channel !== ch) continue
      out.push({
        ...systemRow(rec, row.savedBy),
        id: `${rec.id}:${row.auto}`,
        body: row.text,
        autoId: row.auto,
        system: { kind: 'automation', ik: row.savedBy, auto: row.name },
      })
    }
  })
  return out
}

// The runner posts among `rows` as this device shows them: later copies of a slot left out, and
// the automation named on each post it believes.
export async function withRunnerPosts(
  cx: ServerCtx,
  room: string,
  recs: readonly EventRecord[],
  rows: P2pMessage[]
): Promise<P2pMessage[]> {
  const claimed = recs.filter(r => {
    const c = r.type === 'msg' ? serverWire(r).c : null
    return isRecord(c) && c.via !== undefined
  })
  if (!claimed.length) return rows
  const docs = await roomDocs(cx, room).catch(() => null)
  if (!docs) return rows
  const deps = new Map<string, string[]>()
  for (const r of claimed) deps.set(r.id, await orderedDeps(cx, r, ['msg']))
  const { hidden, named } = readPosts(cx.sumOf(room), docs, recs, deps)
  const latest = new Map<string, string>()
  const shown = new Set(rows.map(r => r.id))
  for (const rec of claimed.slice().sort((a, b) => (a.sortKey < b.sortKey ? -1 : 1))) {
    if (hidden.has(rec.id) || !named.has(rec.id) || !shown.has(rec.id)) continue
    const slot = cardSlot(rec)
    if (!slot) continue
    const previous = latest.get(slot.key)
    if (previous) hidden.add(previous)
    latest.set(slot.key, rec.id)
  }
  return rows
    .filter(m => !hidden.has(m.id))
    .map(m => {
      const auto = named.get(m.id)
      return auto === undefined ? m : { ...m, ...auto }
    })
}
