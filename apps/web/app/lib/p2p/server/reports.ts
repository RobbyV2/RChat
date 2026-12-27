import { REPORT_NOTE_MAX, REPORT_STATUSES, type ReportStatus } from '../../reports'
import { isRecord } from '../../bytes'
import { gatherCard } from '../../automation'
import { b64u, bytesOf, canonicalBytes, fromB64u, randomBytes } from '../canonical'
import { digest } from '../hashing'
import { viaField, viaOf } from '../automation_via'
import { autoPaused, lockedDoc, type AutoDoc, type Held } from '../automation_docs'
import type { Summary } from '../acl/summary'
import { roomDocs } from './docs'
import { managesHere, type Carried } from './runner'
import { answer as decode, core } from '../core_load'
import { serverWire, type ReportRecord } from '../db'
import { validate2, type WireV2 } from '../event_v2'
import { FollowEvidence } from './follow_evidence'
import type { Message } from '../frames'
import { isKeyId, liveCerts, peerId } from '../keys'
import type { Session } from '../session'
import { chanFactsOf, managesAutomationsIn, managesReports, memberOf, membershipOf } from '../state'
import { canView } from '../acl/rules'
import { malformed, readWith, unentitled, volume } from '../strike'
import { guarded, jsonObject, obj, parseJson, str, tagged } from '../../schema'
import { parseQualified } from '../../qualified'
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

// Prepare a separate, voluntary report to the badge issuer. The proposed
// destination is only a hint until the local instance verifies the JWT. No
// request to the issuer and no disclosure of evidence happen at this step.
export async function badgeEvidence(cx: ServerCtx, room: string, about: ReportAbout) {
  if (about.kind === 'server' || cx.myMembership(room) !== 'join') return null
  const summary = cx.sumOf(room)
  const row = about.kind === 'message' ? await cx.db.get('events', about.id) : null
  const actor = about.kind === 'member' ? about.ik : row?.sender
  if (!actor || actor === cx.me) return null
  const binding = memberOf(summary, actor)?.binding
  if (!binding || binding.length > 16384) return null
  const parts = binding.split('.')
  if (parts.length !== 3) return null
  let payload
  try {
    payload = parseJson(
      new TextDecoder('utf-8', { fatal: true }).decode(fromB64u(parts[1])),
      jsonObject
    )
  } catch {
    return null
  }
  if (!payload.ok) return null
  const { sub, iss, aud, ik, exp } = payload.value
  if (
    aud !== 'rchat-p2p-bind' ||
    ik !== actor ||
    typeof sub !== 'string' ||
    typeof exp !== 'number' ||
    exp * 1000 <= cx.clock.now()
  )
    return null
  const { host } = parseQualified(sub)
  if (!host || iss !== 'https://' + host) return null
  const events: string[] = []
  if (about.kind === 'message') {
    if (
      !row ||
      row.room !== room ||
      row.chan !== about.ch ||
      row.disappearAt !== undefined ||
      row.redacted ||
      !canView(chanFactsOf(summary), cx.me, about.ch)
    )
      return null
    const event = validate2(serverWire(row), room)
    if (!event.ok || event.id !== about.id || event.wire.ev.L !== 'c' || event.wire.ev.a !== actor)
      return null
    const proof = await new FollowEvidence().forDevice(cx, room, event.wire)
    if (!proof) return null
    events.push(b64u(canonicalBytes({ wire: event.wire, proof })))
  }
  return {
    host,
    target: { kind: 'p2p_badge' as const, username: sub, binding, p2p_events: events },
  }
}

const REASON_MAX = 32
const PER_SESSION = 20
// Only verified automation runners may use the server allowance. Member
// submissions always use their separate, smaller per-session limit.
const RUNNER_PER_MINUTE = 600
const runnerCounts = new WeakMap<Session, { minute: number; count: number }>()
const QUEUE_META = 'reports_queue'

interface Sent {
  room: string
  id: string
  reason: string
  note: string
  about: ReportAbout
  at: number
  auto?: string
  aid?: string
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
  ...(r.auto ? { auto: r.auto, aid: r.aid, ...viaField(r.auto) } : {}),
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
  if (append && !queue.some(row => row.id === append.id)) queue.push(append)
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

// The runner keeps the normal report identity and delivery limits. The name shown in
// a moderator's inbox comes only from a live document that this device accepts.
export interface ReportAction {
  aid: string
  block: boolean
  reason: string
  note: string
}

export const reportActions = (body: Record<string, unknown>): ReportAction[] =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a => {
    if (!isRecord(a) || typeof a.aid !== 'string') return []
    const block = a.type === 'block' && a.report === true
    if (!block && a.type !== 'report') return []
    return [
      {
        aid: a.aid,
        block,
        reason:
          typeof a.reason === 'string' && a.reason.trim()
            ? a.reason.trim().slice(0, REASON_MAX)
            : 'other',
        note: typeof a.note === 'string' ? a.note : '',
      },
    ]
  })

export function mayReport(s: Summary, held: Held<AutoDoc>, runner: string, about: ReportAbout) {
  if (
    about.kind === 'server' ||
    held.doc.gone ||
    !managesHere(s, runner) ||
    !managesAutomationsIn(s, held.author)
  )
    return false
  if (autoPaused(s.autoState) && !lockedDoc(held.doc)) return false
  if (about.kind === 'member') return about.ik !== runner && membershipOf(s, about.ik) === 'join'
  const facts = chanFactsOf(s)
  return canView(facts, runner, about.ch) && canView(facts, held.author, about.ch)
}

// All runners name the same effect alike. Only its 16-byte id travels, never the
// trigger or command arguments that identify the event on this device.
export const reportId = async (room: string, doc: string, event: string, aid: string) =>
  b64u((await digest(canonicalBytes(['report', room, doc, event, aid]))).slice(0, 16))

export async function fileReport(
  cx: ServerCtx,
  room: string,
  held: Held<AutoDoc>,
  about: ReportAbout,
  action: ReportAction,
  id: string,
  note: string
): Promise<Carried> {
  if (!mayReport(cx.sumOf(room), held, cx.me, about)) return 'refused'
  if (about.kind === 'message') {
    const rec = await cx.db.get('events', about.id)
    if (
      !rec ||
      rec.room !== room ||
      rec.chan !== about.ch ||
      rec.sender === cx.me ||
      rec.disappearAt !== undefined
    )
      return 'skipped'
  }
  const r: Sent = {
    room,
    id,
    about,
    auto: held.doc.id,
    aid: action.aid,
    reason: action.reason,
    note: Array.from(note.trim()).slice(0, REPORT_NOTE_MAX).join(''),
    at: cx.clock.now(),
  }
  // A room may have just one moderator, who is also its only runner.
  const local = takes(cx, r, cx.me) && (await receive(cx, r, cx.me))
  const took = await deliver(cx, r)
  if (!local && !took) await updateQueue(cx, [], r)
  cx.reportsChanged(room)
  return 'done'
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
  auto: str({ max: 64 }).optional(),
  aid: str({ max: 64 }).optional(),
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
  const { room, id, reason, note, auto, aid } = read.v
  const answer = (ok: boolean) => void s.send({ t: 'greported', room, id, ok }).catch(() => {})
  const about = parseAbout(read.v.about)
  if (about === null) return s.strike(malformed('about'))
  if (auto && managesHere(cx.sumOf(room), r.ik)) {
    const minute = Math.floor(cx.clock.now() / 60000)
    const prior = runnerCounts.get(s)
    const count = (prior?.minute === minute ? prior.count : 0) + 1
    runnerCounts.set(s, { minute, count })
    if (count > RUNNER_PER_MINUTE) return s.strike(volume('report'))
  } else {
    const n = (sessionCounts.get(s) ?? 0) + 1
    sessionCounts.set(s, n)
    if (n > PER_SESSION) return s.strike(volume('report'))
  }
  if (about === 'unknown') return answer(false)
  const st = cx.sumOf(room)
  if (cx.myMembership(room) !== 'join' || !takes(cx, { room, about }, cx.me)) return answer(false)
  if (membershipOf(st, r.ik) !== 'join') return s.strike(unentitled('report'))
  if (about.kind === 'member' && about.ik === r.ik) return answer(false)
  if (
    (auto !== undefined || m.via !== undefined || aid !== undefined) &&
    (!auto || !aid || viaOf(m) !== auto)
  )
    return answer(false)
  answer(
    await receive(
      cx,
      { room, id, reason, note: note ?? '', at: cx.clock.now(), auto, aid, about },
      r.ik
    )
  )
}

async function receive(cx: ServerCtx, sent: Sent, from: string) {
  const { room, id, reason, note, about, auto, aid } = sent
  let automation: string | undefined
  if (auto) {
    const docs = await roomDocs(cx, room).catch(() => null)
    const held = docs?.autos.find(a => a.doc.id === auto)
    if (!held || !mayReport(cx.sumOf(room), held, from, about)) return false
    const action = reportActions(held.doc.body).find(a => a.aid === aid)
    if (!action || action.reason !== reason || (action.block && about.kind !== 'message'))
      return false
    const name = held.doc.body.name
    automation = typeof name === 'string' && name.trim() ? name : auto
  }
  // The evidence is our own copy of the message, admitted here; without it we can't take it yet.
  let ev: WireV2 | undefined
  let evidenceAt = sent.at
  if (about.kind === 'message') {
    const held = await cx.db.get('events', about.id).catch(() => undefined)
    if (
      held?.room === room &&
      held.chan === about.ch &&
      held.sender !== from &&
      held.disappearAt === undefined
    ) {
      ev = serverWire(held)
      evidenceAt = held.effTs
    }
  }
  const target =
    about.kind === 'message' ? ev?.ev.a : about.kind === 'member' ? about.ik : undefined
  const card =
    automation && target
      ? {
          minute: Math.floor(evidenceAt / 60_000),
          target,
          channel: about.kind === 'message' ? about.ch : '',
          count: 1,
          entries: [id],
        }
      : undefined
  const rec: ReportRecord = {
    ...(card ? { card } : {}),
    id,
    room,
    from,
    ...(automation ? { auto, automation } : {}),
    at: cx.clock.now(),
    form: formOf(about),
    reason,
    note,
    about,
    ...(ev ? { ev } : {}),
    status: 'open',
  }
  const result = await keepReport(cx, rec).catch(() => 'refused')
  if (result === 'joined') {
    cx.reportsChanged(room)
    return true
  }
  if (result !== 'added') return result === 'duplicate'
  cx.reportsChanged(room)
  void runEvents(cx, room, look =>
    Promise.resolve([reportEvent(look, id, from, reason, rec.at, auto)])
  ).catch(() => {})
  return true
}

export async function reportDone(cx: ServerCtx, room: string, doc: string, id: string) {
  const kept = await cx.db.getAllFromIndex('reports', 'room', room)
  return kept.some(r => r.auto === doc && (r.id === id || r.card?.entries.includes(id)))
}

const evidence = (rec: ReportRecord) =>
  typeof rec.ev?.c?.body === 'string' ? rec.ev.c.body : rec.note

// Use the verified document's card as the inbox principal. A moderator
// running a doc keeps all their own member-report allowances unchanged.
const principal = (rec: ReportRecord) =>
  rec.auto && rec.card
    ? JSON.stringify([rec.auto, rec.card.minute, rec.card.channel, rec.card.target])
    : rec.from

// Check duplicates and the per-reporter limit against the inbox we commit. A second
// runner's copy of the same automation effect also acknowledges the first.
async function keepReport(cx: ServerCtx, rec: ReportRecord) {
  const tx = cx.db.transaction('reports', 'readwrite')
  const old = await tx.store.get(rec.id)
  if (old)
    return old.room === rec.room &&
      (rec.auto ? old.auto === rec.auto : !old.auto && old.from === rec.from)
      ? 'duplicate'
      : 'refused'
  if (rec.about.kind === 'message' && !rec.ev) return 'refused'
  const kept = await tx.store.index('room').getAll(rec.room)
  if (rec.card && rec.auto) {
    const card = rec.card
    if (kept.some(r => r.auto === rec.auto && r.card?.entries.includes(rec.id))) return 'duplicate'
    const minute = kept.filter(r => r.auto === rec.auto && r.card?.minute === card.minute)
    const made = minute.filter(r => r.card?.target).length
    const byTarget = (target: string) =>
      minute.find(r => r.card?.channel === card.channel && r.card.target === target)
    const matching = byTarget(card.target)
    const summary = gatherCard(made, !!matching, '', 1, '', REPORT_NOTE_MAX).summary
    const joined = summary ? byTarget('') : matching
    if (joined?.card) {
      const count = joined.card.count + 1
      const previous = count === 2 ? evidence(joined) : joined.note
      const next = gatherCard(made, !!matching, previous, count, evidence(rec), REPORT_NOTE_MAX)
      const entries = [...joined.card.entries, rec.id].slice(0, next.ids)
      await tx.store.put({ ...joined, note: next.text, card: { ...joined.card, count, entries } })
      await tx.done
      return 'joined'
    }
    if (summary) {
      card.target = ''
      rec.about = { kind: 'server' }
      rec.form = 'server'
      delete rec.ev
      rec.note = gatherCard(made, false, '', 1, '', REPORT_NOTE_MAX).text
    }
  }
  const rows = kept.map(r => ({ id: r.id, from: principal(r), at: r.at, status: r.status }))
  const remove = decode<string[] | null>(
    core().serverReportsAdmit(JSON.stringify(rows), principal(rec))
  )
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
