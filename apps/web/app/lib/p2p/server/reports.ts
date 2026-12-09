import { isRecord } from '../../bytes'
import { REPORT_NOTE_MAX, REPORT_STATUSES, type ReportStatus } from '../../reports'
import { b64u, bytesOf, randomBytes } from '../canonical'
import { serverWire, type ReportRecord } from '../db'
import type { WireV2 } from '../event_v2'
import type { Message } from '../frames'
import { isKeyId, liveCerts, peerId } from '../keys'
import type { Session } from '../session'
import { chanFactsOf, managesReports, membershipOf } from '../state'
import { canView } from '../acl/rules'
import { malformed, readWith, unentitled, volume } from '../strike'
import { guarded, obj, str } from '../../schema'
import type { ServerCtx } from './context'
import { reportEvent, runEvents } from './triggers'
import { ServerError } from './types'

// Reports in a P2P room. A member's device sends one (`greport`) to the online members who
// handle reports and may see what it is about; each keeps it in its own inbox and answers
// `greported`. A report about a message names it; a moderator takes it only once it holds that
// message itself, and keeps its own copy as the evidence. One nobody took is tried again whenever
// such a member comes online, for 7 days. Nothing of it reaches the instance.

export type ReportAbout =
  { kind: 'message'; id: string; ch: string } | { kind: 'member'; ik: string } | { kind: 'server' }

const REASON_MAX = 32
const QUEUE_MS = 7 * 86_400_000
const QUEUE_MAX = 50
const KEPT_MAX = 500
const PER_SESSION = 20
// Open reports one member may have in a moderator's inbox for a room.
const OPEN_PER_REPORTER = 10
const QUEUE_META = 'reports_queue'

interface Sent {
  room: string
  id: string
  reason: string
  note: string
  about: ReportAbout
  at: number
}

const formOf = (about: ReportAbout) =>
  about.kind === 'message' ? 'message' : about.kind === 'member' ? 'user' : 'server'

const wireOf = (r: Sent): Message => ({
  t: 'greport',
  room: r.room,
  id: r.id,
  form: formOf(r.about),
  reason: r.reason,
  note: r.note,
  about: r.about,
})

// Whether `ik` gets this report: they handle reports here, and see the message's channel.
const takes = (cx: ServerCtx, r: Pick<Sent, 'room' | 'about'>, ik: string) => {
  const s = cx.sumOf(r.room)
  if (!managesReports(s, ik)) return false
  return r.about.kind !== 'message' || canView(chanFactsOf(s), ik, r.about.ch)
}

const readQueue = async (cx: ServerCtx): Promise<Sent[]> => {
  const raw = await cx.db.get('meta', QUEUE_META).catch(() => null)
  return Array.isArray(raw) ? (raw as Sent[]) : []
}

const writeQueue = (cx: ServerCtx, q: Sent[]) =>
  cx.db.put('meta', q.slice(-QUEUE_MAX), QUEUE_META).catch(() => {})

// Sends `r` over `s`; whether it was taken.
const offer = async (cx: ServerCtx, s: Session, r: Sent) => {
  const reply = await cx.request(s, wireOf(r))
  return reply?.t === 'greported' && reply.id === r.id && reply.ok === true
}

// Sends `r` to the members who take it and are online; how many took it.
const deliver = async (cx: ServerCtx, r: Sent) => {
  let took = 0
  for (const ik of cx.joinedOthers(r.room)) {
    if (!takes(cx, r, ik)) continue
    const d = cx.deps.node.anyDevicesOf(ik)
    for (const cert of d ? liveCerts(d.certs, d.revocations) : []) {
      const s = await cx.deps.node.dialPeer(peerId(cert.dk), { rci: r.room })
      if (s?.remote?.ik === ik && (await offer(cx, s, r))) {
        took += 1
        break
      }
    }
  }
  return took
}

// Reports something in `room`: to the members who handle reports and are online now, else kept
// to try again. How many took it.
export async function report(
  cx: ServerCtx,
  room: string,
  about: ReportAbout,
  reason: string,
  note: string
): Promise<number> {
  if (cx.myMembership(room) !== 'join') throw new ServerError('Join the server first')
  if (about.kind === 'member' && about.ik === cx.me)
    throw new ServerError("You can't report yourself")
  if (about.kind === 'message') {
    const rec = await cx.db.get('events', about.id)
    if (!rec || rec.room !== room) throw new ServerError('That message is gone')
    if (rec.sender === cx.me) throw new ServerError("You can't report yourself")
  }
  const r: Sent = {
    room,
    id: b64u(randomBytes(16)),
    reason: reason.slice(0, REASON_MAX),
    note: Array.from(note.trim()).slice(0, REPORT_NOTE_MAX).join(''),
    about,
    at: cx.clock.now(),
  }
  const took = await deliver(cx, r)
  if (!took) await writeQueue(cx, [...(await readQueue(cx)), r])
  cx.reportsChanged(room)
  return took
}

// Offers the reports nobody took yet to the member on `s`, where they take them.
export async function retryReports(cx: ServerCtx, s: Session) {
  const ik = s.remote?.ik
  if (!ik) return
  const now = cx.clock.now()
  const q = (await readQueue(cx)).filter(r => now - r.at < QUEUE_MS)
  const left: Sent[] = []
  for (const r of q)
    if (!(cx.myMembership(r.room) === 'join' && takes(cx, r, ik) && (await offer(cx, s, r))))
      left.push(r)
  await writeQueue(cx, left)
  if (left.length !== q.length) for (const r of q) cx.reportsChanged(r.room)
}

// The reports this device still tries to deliver in `room`.
export async function queued(cx: ServerCtx, room: string) {
  return (await readQueue(cx)).filter(r => r.room === room).length
}

const sessionCounts = new WeakMap<Session, number>()

const parseAbout = (x: unknown): ReportAbout | 'unknown' | null => {
  if (!isRecord(x) || typeof x.kind !== 'string') return null
  switch (x.kind) {
    case 'message':
      return typeof x.id === 'string' &&
        x.id.length <= 64 &&
        typeof x.ch === 'string' &&
        x.ch.length <= 64
        ? { kind: 'message', id: x.id, ch: x.ch }
        : null
    case 'member':
      return isKeyId(x.ik) ? { kind: 'member', ik: x.ik } : null
    case 'server':
      return { kind: 'server' }
    default:
      return 'unknown'
  }
}

const isReportId = (x: unknown): x is string => bytesOf(x, 16) !== null

const reportFrame = obj({
  room: str(),
  id: guarded(isReportId, 'a report id'),
  about: guarded(
    (x: unknown): x is unknown => parseAbout(x) !== null,
    'what the report is about'
  ),
  reason: str({ max: REASON_MAX }),
  note: str()
    .refine(note => Array.from(note).length <= REPORT_NOTE_MAX, 'a shorter note')
    .optional(),
})

// A report a member sent us: kept when we handle reports here and it holds together.
export async function onReport(cx: ServerCtx, m: Message, s: Session) {
  const r = s.remote
  const read = readWith(reportFrame, m, 'report')
  if ('unknown' in read) return
  if (!r) return s.strike(malformed('room'))
  if ('strike' in read) return s.strike(read.strike)
  const { room, id, reason, note } = read.v
  const answer = (ok: boolean) => void s.send({ t: 'greported', room, id, ok }).catch(() => {})
  const about = parseAbout(read.v.about)
  if (about === null) return s.strike(malformed('about'))
  const n = (sessionCounts.get(s) ?? 0) + 1
  sessionCounts.set(s, n)
  if (n > PER_SESSION) return s.strike(volume('report'))
  if (about === 'unknown') return answer(false)
  const st = cx.sumOf(room)
  if (cx.myMembership(room) !== 'join' || !takes(cx, { room, about }, cx.me)) return answer(false)
  if (membershipOf(st, r.ik) !== 'join') return s.strike(unentitled('report'))
  if (await cx.db.get('reports', id).catch(() => undefined)) return answer(true)
  // The evidence is our own copy of the message, admitted here; without it we can't take it yet.
  let ev: WireV2 | undefined
  if (about.kind === 'message') {
    const held = await cx.db.get('events', about.id).catch(() => undefined)
    if (!held || held.room !== room || held.chan !== about.ch || held.sender === r.ik)
      return answer(false)
    ev = serverWire(held)
  }
  const open = (await cx.db.getAllFromIndex('reports', 'from', r.ik)).filter(
    x => x.room === room && (x.status === 'open' || x.status === 'in_review')
  )
  if (open.length >= OPEN_PER_REPORTER) return answer(false)
  const rec: ReportRecord = {
    id,
    room,
    from: r.ik,
    at: cx.clock.now(),
    form: formOf(about),
    reason,
    note: note ?? '',
    about,
    ...(ev ? { ev } : {}),
    status: 'open',
  }
  await cx.db.put('reports', rec)
  await trim(cx, room)
  answer(true)
  cx.reportsChanged(room)
  void runEvents(cx, room, look =>
    Promise.resolve([reportEvent(look, id, r.ik, reason, rec.at)])
  ).catch(() => {})
}

// Past `KEPT_MAX` in a room: the oldest closed reports go first, then the oldest of whoever
// sent the most.
const trim = async (cx: ServerCtx, room: string) => {
  const kept = await cx.db.getAllFromIndex('reports', 'room', room)
  let over = kept.length - KEPT_MAX
  if (over <= 0) return
  const closed = kept
    .filter(r => r.status === 'resolved' || r.status === 'dismissed')
    .sort((a, b) => a.at - b.at)
  const gone = new Set(closed.slice(0, over).map(r => r.id))
  over -= gone.size
  while (over > 0) {
    const by = new Map<string, ReportRecord[]>()
    for (const r of kept) if (!gone.has(r.id)) by.set(r.from, [...(by.get(r.from) ?? []), r])
    const most = [...by.values()].sort((a, b) => b.length - a.length)[0]
    if (!most) break
    gone.add(most.sort((a, b) => a.at - b.at)[0].id)
    over -= 1
  }
  for (const id of gone) await cx.db.delete('reports', id)
}

// The reports this device keeps of `room`, the newest first.
export async function reportsOf(cx: ServerCtx, room: string): Promise<ReportRecord[]> {
  const kept = await cx.db.getAllFromIndex('reports', 'room', room)
  return kept.sort((a, b) => b.at - a.at)
}

export async function setReportStatus(cx: ServerCtx, id: string, status: ReportStatus) {
  if (!REPORT_STATUSES.includes(status)) throw new ServerError('Unknown status')
  const rec = await cx.db.get('reports', id)
  if (!rec) throw new ServerError('That report is gone')
  await cx.db.put('reports', { ...rec, status })
  cx.reportsChanged(rec.room)
}
