import { isRecord } from '../../bytes'
import { ONBOARDING_RUN } from '../../automation_device'
import {
  assembleOnboarding,
  checkAnswers,
  missing,
  ONB_PARTS,
  rulesDue,
  type OnbAnswers,
  type OnbPart,
} from '../../automation'
import { onboardingOf, type Docs } from '../automation_docs'
import { mayAdmit } from '../automation_runner'
import { serverWire } from '../db'
import type { Message } from '../frames'
import { liveCerts, peerId } from '../keys'
import { bridgesOf, gateBatch } from '../member_gate'
import type { Session } from '../session'
import { can, memberOf, membershipOf, permsOf, rankOf, roleRank } from '../state'
import { ROLES, rulesOf } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { malformed, readWith, unentitled, volume } from '../strike'
import { anything, int, obj, str } from '../../schema'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'
import { assignRole, revokeRole } from './roles'
import { take, type Turn } from './runner'
import { ServerError } from './types'

// Admission to a P2P server whose onboarding names a Member role: a member without it waits.
// They agree to the rules and answer the questions on their own device, which keeps the answer and
// sends it (`onb_answer`) to the online members who give roles. A device that gets it checks the
// answer against the server's onboarding with the shared rules and, when nothing is left, gives
// the role. An answer nobody took is offered again when such a member comes online, for 7 days.
// Nothing of it reaches the instance.

export interface OnbAnswer {
  room: string
  // The rules version agreed to.
  v: number | null
  answers: OnbAnswers
  at: number
}

export type MemberState = 'in' | 'pending' | 'held'

export interface MyAdmission {
  state: MemberState
  missing: Record<string, unknown>[]
  rulesVersion: number | null
  // The rules version this identity is asked to agree to while it is behind it.
  rulesDue: number | null
  answers: OnbAnswers
}

const QUEUE_MS = 7 * 86_400_000
const QUEUE_META = 'onb_answers'
// Answers this device took but could not let in on (a moderator has to), by room and identity.
const WAITING_META = 'onb_waiting'
const WAITING_MAX = 500
const PER_SESSION = 20
const ID_MAX = 16
const IN = 0
const PENDING = 1

// The onboarding config the docs make.
export const assembled = (docs: Docs): Record<string, unknown> => {
  const parts = onboardingOf(docs)
  return assembleOnboarding(
    Object.fromEntries(
      ONB_PARTS.flatMap((p: OnbPart) => (parts[p] ? [[p, parts[p]]] : []))
    ) as Partial<Record<OnbPart, unknown>>
  )
}

// The server's onboarding config from the docs that apply.
export async function configOf(cx: ServerCtx, room: string): Promise<Record<string, unknown>> {
  return assembled(await roomDocs(cx, room))
}

// The role that lets members in, when onboarding is on and names one the server has.
export const memberRole = (config: Record<string, unknown>, s: Summary): string | null => {
  const role = config.member_role
  return config.enabled === true && typeof role === 'string' && s.roles[role] ? role : null
}

// Whether `ik` waits to be let in: a member without the Member role. Owners never wait.
export const waits = (s: Summary, role: string | null, ik: string) => {
  const m = memberOf(s, ik)
  return role !== null && m?.m === 'join' && !s.owners.includes(ik) && !m.roles.includes(role)
}

// What `ik` still has to do, by the facts every device of the server sees alike: their join and
// what they answered. The instance's facts (account age, a backup phrase, SSO, proof of work)
// can't be asked for in a P2P server.
const factsOf = (
  s: Summary,
  ik: string,
  answer: Pick<OnbAnswer, 'v' | 'answers'> | null,
  now: number,
  gate: number
) => ({
  now: Math.floor(now / 1000),
  gate,
  account_created_at: 0,
  joined_at: Math.floor((memberOf(s, ik)?.joinTs ?? now) / 1000),
  has_phrase: false,
  has_sso: false,
  pow_at: null,
  pow_enabled: false,
  pow_exempt: false,
  rules_version: answer?.v ?? null,
  answered: Object.keys(answer?.answers ?? {}),
  application_filled: [],
  approved: false,
  approval_required: false,
  managed: false,
  grandfathered: false,
  hold: null,
})

export const missingFor = (
  config: Record<string, unknown>,
  s: Summary,
  ik: string,
  answer: Pick<OnbAnswer, 'v' | 'answers'> | null,
  now: number
): Record<string, unknown>[] | null => missing(config, factsOf(s, ik, answer, now, PENDING))

// Whether `ik` gives roles here, so answers go to them.
const admits = (s: Summary, ik: string) =>
  membershipOf(s, ik) === 'join' && (s.owners.includes(ik) || can(s, ik, ROLES))

const readQueue = async (cx: ServerCtx): Promise<OnbAnswer[]> => {
  const raw = await cx.db.get('meta', QUEUE_META).catch(() => null)
  return Array.isArray(raw) ? (raw as OnbAnswer[]) : []
}

const writeQueue = (cx: ServerCtx, q: OnbAnswer[]) =>
  cx.db.put('meta', q, QUEUE_META).catch(() => {})

const wireOf = (a: OnbAnswer): Message => ({
  t: 'onb_answer',
  room: a.room,
  ...(a.v !== null ? { v: a.v } : {}),
  answers: a.answers,
})

const offer = async (cx: ServerCtx, s: Session, a: OnbAnswer) => {
  const reply = await cx.request(s, wireOf(a))
  return reply?.t === 'onb_answered' && reply.room === a.room && reply.ok === true
}

// Sends `a` to one device of each online member who gives roles: those whose devices run the
// server's onboarding take turns letting us in. Whether one took it.
const deliver = async (cx: ServerCtx, a: OnbAnswer) => {
  const s = cx.sumOf(a.room)
  let took = false
  for (const ik of cx.joinedOthers(a.room)) {
    if (!admits(s, ik)) continue
    const d = cx.deps.node.anyDevicesOf(ik)
    for (const cert of d ? liveCerts(d.certs, d.revocations) : []) {
      const ses = await cx.deps.node.dialPeer(peerId(cert.dk), { rci: a.room })
      if (ses?.remote?.ik !== ik) continue
      if (await offer(cx, ses, a)) {
        took = true
        break
      }
    }
  }
  return took
}

// This device's own answer in `room`, kept until it is let in.
export async function myAnswer(cx: ServerCtx, room: string): Promise<OnbAnswer | null> {
  return (await readQueue(cx)).find(a => a.room === room) ?? null
}

// Where this device's identity stands in `room`, by the server's onboarding.
export async function myAdmission(cx: ServerCtx, room: string): Promise<MyAdmission> {
  const s = cx.sumOf(room)
  const config = await configOf(cx, room)
  const mine = await myAnswer(cx, room)
  const base = {
    rulesVersion: mine?.v ?? null,
    rulesDue: rulesDue(config, factsOf(s, cx.me, mine, cx.clock.now(), IN)),
    answers: mine?.answers ?? {},
  }
  const role = memberRole(config, s)
  if (!role || !waits(s, role, cx.me)) return { state: 'in', missing: [], ...base }
  if (await heldIn(cx, room, role, cx.me))
    return { state: 'held', missing: [{ kind: 'held' }], ...base }
  return {
    state: 'pending',
    missing: missingFor(config, s, cx.me, mine, cx.clock.now()) ?? [],
    ...base,
  }
}

// Agrees to the rules at `v` and gives `answers` (null keeps the earlier ones) in `room`, keeps
// them on this device and offers them to the members who let people in. Whether one did.
export async function answer(
  cx: ServerCtx,
  room: string,
  v: number | null,
  answers: OnbAnswers | null
): Promise<boolean> {
  if (cx.myMembership(room) !== 'join') throw new ServerError('Join the server first')
  const config = await configOf(cx, room)
  const before = await myAnswer(cx, room)
  const picks = answers ?? before?.answers ?? {}
  const read = checkAnswers(config, picks)
  if ('problems' in read) throw new ServerError("Those answers don't fit this server's questions")
  const a: OnbAnswer = {
    room,
    v: v ?? before?.v ?? null,
    answers: read.ok,
    at: cx.clock.now(),
  }
  await writeQueue(cx, [...(await readQueue(cx)).filter(x => x.room !== room), a])
  const s = cx.sumOf(room)
  if (!waits(s, memberRole(config, s), cx.me)) return true
  const took = await deliver(cx, a)
  cx.changed(room)
  return took
}

// Offers our answers that nobody took yet to the member on `s`, where they let people in.
export async function retryAnswers(cx: ServerCtx, s: Session) {
  const ik = s.remote?.ik
  if (!ik) return
  const now = cx.clock.now()
  const q = (await readQueue(cx)).filter(a => now - a.at < QUEUE_MS)
  for (const a of q) {
    const st = cx.sumOf(a.room)
    if (cx.myMembership(a.room) !== 'join' || !admits(st, ik)) continue
    const config = await configOf(cx, a.room).catch(() => null)
    if (config && waits(st, memberRole(config, st), cx.me) && (await offer(cx, s, a)))
      cx.changed(a.room)
  }
  await writeQueue(cx, q)
}

// Whether a moderator took the Member role from `ik`: the latest admitted assign or revoke of the
// role to them is a revoke by someone else. Every device reads it from the same events, and
// nobody but a moderator's Let in gives the role to them again.
export async function heldIn(cx: ServerCtx, room: string, role: string, ik: string) {
  const of = (type: 'assign' | 'revoke') =>
    cx.db.getAllFromIndex(
      'events',
      'room_type_sort',
      IDBKeyRange.bound([room, type, ''], [room, type, '￿'])
    )
  const recs = (await Promise.all([of('assign'), of('revoke')])).flat()
  let latest: { aseq: number; revoke: boolean; by: string } | null = null
  for (const r of recs) {
    if (r.aseq === undefined) continue
    const c = serverWire(r).c as Record<string, unknown> | undefined
    if (c?.to !== ik || c.role !== role) continue
    if (!latest || r.aseq > latest.aseq)
      latest = { aseq: r.aseq, revoke: r.type === 'revoke', by: r.sender }
  }
  return latest !== null && latest.revoke && latest.by !== ik
}

interface Waiting {
  ik: string
  v: number | null
  answers: OnbAnswers
  at: number
}

type WaitingStore = Record<string, Waiting[]>

const readWaiting = async (cx: ServerCtx): Promise<WaitingStore> => {
  const raw = await cx.db.get('meta', WAITING_META).catch(() => null)
  return isRecord(raw) ? (raw as WaitingStore) : {}
}

const keepWaiting = async (cx: ServerCtx, room: string, w: Waiting) => {
  const all = await readWaiting(cx)
  const list = [...(all[room] ?? []).filter(x => x.ik !== w.ik), w].slice(-WAITING_MAX)
  await cx.db.put('meta', { ...all, [room]: list }, WAITING_META).catch(() => {})
}

export interface WaitingRow {
  ik: string
  state: 'pending' | 'held'
  joinedAt: number | null
  // What is left by the last answer this device got from them.
  missing: string[]
  answers: OnbAnswers
}

// The same queue backs the count and the moderator's list. The signed summary is
// immutable and usually survives many presence-only updates.
const queues = new WeakMap<Summary, { role: string; ids: string[] }>()
export function waitingIds(s: Summary, role: string): string[] {
  const cached = queues.get(s)
  if (cached?.role === role) return cached.ids
  const bridges = new Set(bridgesOf(s))
  const ids = Object.keys(s.members).filter(ik => !bridges.has(ik) && waits(s, role, ik))
  queues.set(s, { role, ids })
  return ids
}

// The members of `room` who wait to be let in, the ones who joined first first, with the answers
// this device got from them.
export async function waitingList(cx: ServerCtx, room: string): Promise<WaitingRow[]> {
  const s = cx.sumOf(room)
  const config = await configOf(cx, room)
  const role = memberRole(config, s)
  if (!role) return []
  const kept = new Map(((await readWaiting(cx))[room] ?? []).map(w => [w.ik, w]))
  const now = cx.clock.now()
  const rows: WaitingRow[] = []
  for (const ik of waitingIds(s, role)) {
    const w = kept.get(ik) ?? null
    const held = await heldIn(cx, room, role, ik)
    rows.push({
      ik,
      state: held ? 'held' : 'pending',
      joinedAt: memberOf(s, ik)?.joinTs ?? null,
      missing: held ? ['held'] : (missingFor(config, s, ik, w, now) ?? []).map(m => String(m.kind)),
      answers: w?.answers ?? {},
    })
  }
  return rows.sort((a, b) => (a.joinedAt ?? 0) - (b.joinedAt ?? 0) || (a.ik < b.ik ? -1 : 1))
}

// A moderator's Let in: this device gives `ik` the Member role, past whatever is left.
export async function letIn(cx: ServerCtx, room: string, ik: string) {
  const s = cx.sumOf(room)
  const role = memberRole(await configOf(cx, room), s)
  if (!role) throw new ServerError("This server doesn't let people in by a role")
  if (bridgesOf(s).includes(ik) || !waits(s, role, ik)) return
  await assignRole(cx, room, ik, role)
}

// A batch acts on the confirmed pending queue. The signed event still checks the
// assigning member's permissions and rank. Never override a hold that came in meanwhile.
export async function letInAll(cx: ServerCtx, room: string, before: number): Promise<number> {
  const role = memberRole(await configOf(cx, room), cx.sumOf(room))
  if (!role) throw new ServerError("This server doesn't let people in by a role")
  const names = (await waitingList(cx, room))
    .filter(w => w.state === 'pending' && w.joinedAt !== null && w.joinedAt < before)
    .map(w => w.ik)
  let given = 0
  for (const ik of gateBatch(names)) {
    if (await heldIn(cx, room, role, ik)) continue
    const s = cx.sumOf(room)
    if (
      !waits(s, role, ik) ||
      bridgesOf(s).includes(ik) ||
      (memberOf(s, ik)?.joinTs ?? Infinity) >= before
    )
      continue
    try {
      await assignRole(cx, room, ik, role)
      given++
    } catch (error) {
      if (!(error instanceof ServerError)) throw error
    }
  }
  return given
}

// A moderator's Send to the waiting room: this device takes the Member role from `ik`. Until a
// moderator lets them in again, no device gives it back for their answers.
export async function holdMember(cx: ServerCtx, room: string, ik: string, reason?: string) {
  const s = cx.sumOf(room)
  const role = memberRole(await configOf(cx, room), s)
  if (!role) throw new ServerError("This server doesn't let people in by a role")
  if (!memberOf(s, ik)?.roles.includes(role)) return
  await revokeRole(cx, room, ik, role, reason)
}

const sessionCounts = new WeakMap<Session, number>()

const idList = (x: unknown, max: number): string[] | null =>
  Array.isArray(x) &&
  x.length <= max &&
  x.every(id => typeof id === 'string' && id.length >= 1 && id.length <= ID_MAX)
    ? (x as string[])
    : null

const parseAnswers = (cx: ServerCtx, x: unknown): OnbAnswers | null => {
  if (!isRecord(x)) return null
  const lim = cx.local.automation
  const entries = Object.entries(x)
  if (entries.length > lim.questions) return null
  const out: OnbAnswers = {}
  for (const [q, picks] of entries) {
    const ids = idList(picks, lim.choices)
    if (q.length < 1 || q.length > ID_MAX || !ids) return null
    out[q] = ids
  }
  return out
}

// An answer a member who waits sent us: when we give roles here and nothing is left for them, we
// give them the Member role.
const answerFrame = obj({
  room: str(),
  v: int({ min: 0 }).optional(),
  answers: anything.optional(),
})

export async function onAnswer(cx: ServerCtx, m: Message, s: Session) {
  const r = s.remote
  const frame = readWith(answerFrame, m, 'room')
  if ('unknown' in frame) return
  if (!r) return s.strike(malformed('room'))
  if ('strike' in frame) return s.strike(frame.strike)
  const { room, v } = frame.v
  const answers = parseAnswers(cx, frame.v.answers)
  if (!answers) return s.strike(malformed('answers'))
  const reply = (ok: boolean, left: string[] = []) =>
    void s.send({ t: 'onb_answered', room, ok, ...(left.length ? { left } : {}) }).catch(() => {})
  const n = (sessionCounts.get(s) ?? 0) + 1
  sessionCounts.set(s, n)
  if (n > PER_SESSION) return s.strike(volume('onb_answer'))
  const st = cx.sumOf(room)
  if (cx.myMembership(room) !== 'join' || !admits(st, cx.me)) return reply(false)
  if (membershipOf(st, r.ik) !== 'join') return s.strike(unentitled('onb_answer'))
  if (bridgesOf(st).includes(r.ik)) return reply(false)
  const docs = await roomDocs(cx, room).catch(() => null)
  const config = docs ? assembled(docs) : null
  const role = config ? memberRole(config, st) : null
  if (!docs || !config || !role) return reply(false)
  if (!waits(st, role, r.ik)) return reply(true)
  const read = checkAnswers(config, answers)
  if ('problems' in read) return reply(false)
  const left = missingFor(config, st, r.ik, { v: v ?? null, answers: read.ok }, cx.clock.now())
  if (left === null) return reply(false)
  if (await heldIn(cx, room, role, r.ik)) return reply(false, ['held'])
  if (left.length) {
    await keepWaiting(cx, room, { ik: r.ik, v: v ?? null, answers: read.ok, at: cx.clock.now() })
    cx.changed(room)
    return reply(
      false,
      left.map(x => String(x.kind))
    )
  }
  const turn = admission(cx, room, r.ik, role, docs.onboarding.requirements?.author ?? null)
  const taken = take(cx, turn)
  const first = await Promise.race([taken, Promise.resolve(null)])
  reply(first === null || first === 'busy' || first === 'acted' || first === 'seen')
  void taken.then(() => cx.changed(room))
}

const standingOf = (s: Summary, ik: string) => ({ bits: permsOf(s, ik), rank: rankOf(s, ik) })

// Letting `ik` in by giving them the Member role, for the onboarding saved by `author`: this
// device's turn among the members online who give roles, within both the author's authority and
// its own.
export const admission = (
  cx: ServerCtx,
  room: string,
  ik: string,
  role: string,
  author: string | null
): Turn => ({
  room,
  event: `onb\n${ik}`,
  authors: author ? [author] : [],
  automation: ONBOARDING_RUN,
  locked: false,
  pausable: false,
  moderation: false,
  allowed: s =>
    !bridgesOf(s).includes(ik) &&
    author !== null &&
    mayAdmit(
      standingOf(s, author),
      standingOf(s, cx.me),
      { rank: rankOf(s, ik) },
      { rank: roleRank(s, role), bits: s.roles[role]?.bits ?? 0 },
      rulesOf(s.rules)
    ),
  eligible: (s, x) => admits(s, x),
  done: s => !waits(s, role, ik),
  act: () => cx.emit(room, 'assign', () => ({ to: ik, role })).then(() => {}),
})
