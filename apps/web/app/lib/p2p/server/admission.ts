import { isRecord } from '../../bytes'
import {
  assembleOnboarding,
  checkAnswers,
  missing,
  ONB_PARTS,
  type OnbAnswers,
  type OnbPart,
} from '../../automation'
import { onboardingOf } from '../automation_docs'
import type { Message } from '../frames'
import { liveCerts, peerId } from '../keys'
import type { Session } from '../session'
import { can, memberOf, membershipOf } from '../state'
import { ROLES } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { malformed, unentitled, volume } from '../strike'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'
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

export type MemberState = 'in' | 'pending'

export interface MyAdmission {
  state: MemberState
  missing: Record<string, unknown>[]
  rulesVersion: number | null
  answers: OnbAnswers
}

const QUEUE_MS = 7 * 86_400_000
const QUEUE_META = 'onb_answers'
const PER_SESSION = 20
const ID_MAX = 16
const PENDING = 1

// The server's onboarding config from the docs that apply.
export async function configOf(cx: ServerCtx, room: string): Promise<Record<string, unknown>> {
  const parts = onboardingOf(await roomDocs(cx, room))
  return assembleOnboarding(
    Object.fromEntries(
      ONB_PARTS.flatMap((p: OnbPart) => (parts[p] ? [[p, parts[p]]] : []))
    ) as Partial<Record<OnbPart, unknown>>
  )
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
export const missingFor = (
  config: Record<string, unknown>,
  s: Summary,
  ik: string,
  answer: Pick<OnbAnswer, 'v' | 'answers'> | null,
  now: number
): Record<string, unknown>[] | null =>
  missing(config, {
    now: Math.floor(now / 1000),
    gate: PENDING,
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

// Sends `a` to the online members who give roles until one lets us in.
const deliver = async (cx: ServerCtx, a: OnbAnswer) => {
  const s = cx.sumOf(a.room)
  for (const ik of cx.joinedOthers(a.room)) {
    if (!admits(s, ik)) continue
    const d = cx.deps.node.anyDevicesOf(ik)
    for (const cert of d ? liveCerts(d.certs, d.revocations) : []) {
      const ses = await cx.deps.node.dialPeer(peerId(cert.dk), { rci: a.room })
      if (ses?.remote?.ik === ik && (await offer(cx, ses, a))) return true
    }
  }
  return false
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
  const base = { rulesVersion: mine?.v ?? null, answers: mine?.answers ?? {} }
  if (!waits(s, memberRole(config, s), cx.me)) return { state: 'in', missing: [], ...base }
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
export async function onAnswer(cx: ServerCtx, m: Message, s: Session) {
  const r = s.remote
  const room = m.room
  if (!r || typeof room !== 'string') return s.strike(malformed('room'))
  const v = m.v
  if (v !== undefined && !(typeof v === 'number' && Number.isSafeInteger(v) && v >= 0))
    return s.strike(malformed('v'))
  const answers = parseAnswers(cx, m.answers)
  if (!answers) return s.strike(malformed('answers'))
  const reply = (ok: boolean, left: string[] = []) =>
    void s.send({ t: 'onb_answered', room, ok, ...(left.length ? { left } : {}) }).catch(() => {})
  const n = (sessionCounts.get(s) ?? 0) + 1
  sessionCounts.set(s, n)
  if (n > PER_SESSION) return s.strike(volume('onb_answer'))
  const st = cx.sumOf(room)
  if (cx.myMembership(room) !== 'join' || !admits(st, cx.me)) return reply(false)
  if (membershipOf(st, r.ik) !== 'join') return s.strike(unentitled('onb_answer'))
  const config = await configOf(cx, room).catch(() => null)
  const role = config ? memberRole(config, st) : null
  if (!config || !role) return reply(false)
  if (!waits(st, role, r.ik)) return reply(true)
  const read = checkAnswers(config, answers)
  if ('problems' in read) return reply(false)
  const left = missingFor(config, st, r.ik, { v: v ?? null, answers: read.ok }, cx.clock.now())
  if (left === null) return reply(false)
  if (left.length)
    return reply(
      false,
      left.map(x => String(x.kind))
    )
  try {
    await cx.emit(room, 'assign', () => ({ to: r.ik, role }))
  } catch {
    return reply(false)
  }
  reply(true)
}
