import { REPORT_NOTE_MAX, REPORT_STATUSES, type ReportStatus } from '../../reports'
import { b64u, bytesOf, randomBytes } from '../canonical'
import { answer as decode, core } from '../core_load'
import { serverWire, type ReportRecord } from '../db'
import type { WireV2 } from '../event_v2'
import type { Message } from '../frames'
import { isKeyId, liveCerts, peerId } from '../keys'
import type { Session } from '../session'
import { chanFactsOf, managesReports, membershipOf } from '../state'
import { canView } from '../acl/rules'
import { malformed, readWith, unentitled, volume } from '../strike'
import { guarded, obj, str, tagged } from '../../schema'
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
const PER_SESSION = 20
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

// The core returns indices so the exact original evidence and note stay on this device.
const pending = (raw: unknown, sent: string[], now: number, append?: Sent) => {
  const queue: Sent[] = Array.isArray(raw) ? [...raw] : []
  if (append) queue.push(append)
  const keep = decode<number[]>(
    core().serverReportsPending(
      JSON.stringify(queue.map(r => [r.id, r.at])),
      JSON.stringify(sent),
      now
    )
  )
  return keep.map(i => queue[i])
}

const readQueue = async (cx: ServerCtx) =>
  pending(await cx.db.get('meta', QUEUE_META), [], cx.clock.now())

// Remove only successful deliveries from the latest queue. No network call is made
// between reading and writing it, and reports from other rooms share this transaction.
async function updateQueue(cx: ServerCtx, sent: string[], append?: Sent) {
  const tx = cx.db.transaction('meta', 'readwrite')
  const raw = await tx.store.get(QUEUE_META)
  const q = pending(raw, sent, cx.clock.now(), append)
  if (append || (Array.isArray(raw) && raw.length !== q.length)) await tx.store.put(q, QUEUE_META)
  await tx.done
}

// Sends `r` over `s`; whether it was taken.
const offer = async (cx: ServerCtx, s: Session, r: Sent) => {
  const reply = await cx.request(s, wireOf(r))
  return reply?.t === 'greported' && reply.room === r.room && reply.id === r.id && reply.ok === true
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
    if (!rec || rec.room !== room || rec.chan !== about.ch)
      throw new ServerError('That message is gone')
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
  if (!took) await updateQueue(cx, [], r)
  cx.reportsChanged(room)
  return took
}

// Offers the reports nobody took yet to the member on `s`, where they take them.
export async function retryReports(cx: ServerCtx, s: Session) {
  const ik = s.remote?.ik
  if (!ik) return
  const sent: string[] = []
  const changed = new Set<string>()
  for (const r of await readQueue(cx)) {
    if (cx.myMembership(r.room) === 'join' && takes(cx, r, ik) && (await offer(cx, s, r))) {
      sent.push(r.id)
      changed.add(r.room)
    }
  }
  await updateQueue(cx, sent)
  for (const room of changed) cx.reportsChanged(room)
}

// The reports this device still tries to deliver in `room`.
export async function queued(cx: ServerCtx, room: string) {
  return (await readQueue(cx)).filter(r => r.room === room).length
}

const sessionCounts = new WeakMap<Session, number>()

const aboutSchema = tagged('kind', {
  message: obj({ id: str({ max: 64 }), ch: str({ max: 64 }) }),
  member: obj({ ik: guarded(isKeyId, 'a key id') }),
  server: obj({}),
})

// What a report is about; `unknown` for a kind this version has no name for, null for a
// malformed one.
const parseAbout = (x: unknown): ReportAbout | 'unknown' | null => {
  const read = aboutSchema.parse(x)
  if (read.ok) return read.value
  return read.unknown ? 'unknown' : null
}

const isReportId = (x: unknown): x is string => bytesOf(x, 16) !== null

const reportFrame = obj({
  room: str(),
  id: guarded(isReportId, 'a report id'),
  about: guarded((x: unknown): x is unknown => parseAbout(x) !== null, 'what the report is about'),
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
  if (about.kind === 'member' && about.ik === r.ik) return answer(false)
  // The evidence is our own copy of the message, admitted here; without it we can't take it yet.
  let ev: WireV2 | undefined
  if (about.kind === 'message') {
    const held = await cx.db.get('events', about.id).catch(() => undefined)
    if (held?.room === room && held.chan === about.ch && held.sender !== r.ik) ev = serverWire(held)
  }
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
  const result = await keepReport(cx, rec).catch(() => 'refused')
  if (result !== 'added') return answer(result === 'duplicate')
  answer(true)
  cx.reportsChanged(room)
  void runEvents(cx, room, look =>
    Promise.resolve([reportEvent(look, id, r.ik, reason, rec.at)])
  ).catch(() => {})
}

// Check duplicates and the per-reporter limit against the inbox we commit. A second
// copy only acknowledges the first in that same room and from that same reporter.
async function keepReport(cx: ServerCtx, rec: ReportRecord) {
  const tx = cx.db.transaction('reports', 'readwrite')
  const old = await tx.store.get(rec.id)
  if (old) return old.room === rec.room && old.from === rec.from ? 'duplicate' : 'refused'
  if (rec.about.kind === 'message' && !rec.ev) return 'refused'
  const kept = await tx.store.index('room').getAll(rec.room)
  const rows = kept.map(({ id, from, at, status }) => ({ id, from, at, status }))
  const remove = decode<string[] | null>(core().serverReportsAdmit(JSON.stringify(rows), rec.from))
  if (!remove) return 'refused'
  for (const id of remove) await tx.store.delete(id)
  await tx.store.add(rec)
  await tx.done
  return 'added'
}

// The reports this device keeps of `room`, the newest first.
export async function reportsOf(cx: ServerCtx, room: string): Promise<ReportRecord[]> {
  const kept = await cx.db.getAllFromIndex('reports', 'room', room)
  return kept.sort((a, b) => b.at - a.at)
}

export async function setReportStatus(cx: ServerCtx, id: string, status: ReportStatus) {
  if (!REPORT_STATUSES.includes(status)) throw new ServerError('Unknown status')
  const tx = cx.db.transaction('reports', 'readwrite')
  const rec = await tx.store.get(id)
  if (!rec) throw new ServerError('That report is gone')
  await tx.store.put({ ...rec, status })
  await tx.done
  cx.reportsChanged(rec.room)
}
