import { isRecord } from '../../bytes'
import { ONBOARDING_RUN } from '../../automation_device'
import {
  assembleOnboarding,
  checkAnswers,
  checkApplication,
  missing,
  ONB_PARTS,
  rulesDue,
  type OnbAnswers,
  type OnbApplication,
  type OnbPart,
} from '../../automation'
import { onboardingOf, type Docs } from '../automation_docs'
import { mayAdmit } from '../automation_runner'
import { serverWire } from '../db'
import type { Message } from '../frames'
import { liveCerts, peerId } from '../keys'
import { bridgesOf, gateBatch, stillWaiting, waitingMembers } from '../member_gate'
import { answer as decode, core } from '../core_load'
import type { Session } from '../session'
import { can, memberOf, membershipOf, permsOf, rankOf, roleRank } from '../state'
import { ROLES, rulesOf } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { malformed, readWith, unentitled, volume } from '../strike'
import { anything, int, obj, record, str } from '../../schema'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'
import { memberRoleNow } from './roles'
import { snapshots, restoreNow } from './staff_safety'
import { take, type Turn } from './runner'
import { ServerAuthorityDenied, ServerError } from './types'

// Admission to a P2P server whose onboarding names a Member role: a member without it waits.
// They agree to the rules and answer the questions on their own device, which keeps the answer and
// sends it (`onb_answer`) to the online members who give roles. A device that gets it checks the
// answer against the server's onboarding with the shared rules and, when nothing is left, gives
// the role. An answer nobody took is offered again when such a member comes online, for 7 days.
// Nothing of it reaches the instance.

interface Submission {
  // The rules version agreed to.
  v: number | null
  answers: OnbAnswers
  // A missing field leaves a previous submission alone. An empty map clears it.
  application?: OnbApplication
}

export interface OnbAnswer extends Submission {
  room: string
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
  application?: OnbApplication
}

const QUEUE_MS = 7 * 86_400_000
const QUEUE_META = 'onb_answers'
// Answers this device took but could not let in on (a moderator has to), by room and identity.
const WAITING_META = 'onb_waiting'
const WAITING_MAX = 500
const PER_SESSION = 20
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
const factsOf = (s: Summary, ik: string, answer: Submission | null, now: number, gate: number) => ({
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
  application_filled: Object.keys(answer?.application ?? {}),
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
  answer: Submission | null,
  now: number
): Record<string, unknown>[] | null => missing(config, factsOf(s, ik, answer, now, PENDING))

// Whether `ik` gives roles here, so answers go to them.
const admits = (s: Summary, ik: string) =>
  membershipOf(s, ik) === 'join' &&
  (s.owners.includes(ik) || can(s, ik, ROLES)) &&
  !bridgesOf(s).includes(ik)

// Check text on both ends of the private exchange. A queued application can also
// outlive its prompts, so recheck it before displaying or forwarding it.
const formOf = (
  config: Record<string, unknown>,
  application?: OnbApplication
): Pick<Submission, 'application'> | null => {
  if (application === undefined) return {}
  const result = checkApplication(config, application)
  return 'ok' in result ? { application: result.ok } : null
}

const answersOf = (raw: unknown) => (Array.isArray(raw) ? (raw as OnbAnswer[]) : [])

const readQueue = async (cx: ServerCtx) =>
  answersOf(await cx.db.get('meta', QUEUE_META).catch(() => null))

// Room locks are separate. Read and update the shared answer list in one database
// transaction so a reply or retry in one room cannot overwrite another room's answer.
async function updateQueue<T>(cx: ServerCtx, update: (q: OnbAnswer[]) => [OnbAnswer[], T]) {
  const tx = cx.db.transaction('meta', 'readwrite')
  const old = answersOf(await tx.store.get(QUEUE_META))
  const [next, result] = update(old)
  if (next !== old) await tx.store.put(next, QUEUE_META)
  await tx.done
  return result
}

const wireOf = (a: OnbAnswer): Message => ({
  t: 'onb_answer',
  room: a.room,
  ...(a.v !== null ? { v: a.v } : {}),
  answers: a.answers,
  ...(a.application ? { application: a.application } : {}),
})

const offer = async (cx: ServerCtx, s: Session, a: OnbAnswer) => {
  // Dialing and retries can outlast a moderator's authority.
  if (!s.remote || !admits(cx.sumOf(a.room), s.remote.ik) || cx.myMembership(a.room) !== 'join')
    return false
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
  const kept = await myAnswer(cx, room)
  const form = formOf(config, kept?.application)
  const mine = kept && { v: kept.v, answers: kept.answers, ...form }
  const base = {
    rulesVersion: mine?.v ?? null,
    rulesDue: rulesDue(config, factsOf(s, cx.me, mine, cx.clock.now(), IN)),
    answers: mine?.answers ?? {},
    ...form,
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
  answers: OnbAnswers | null,
  application?: OnbApplication
): Promise<boolean> {
  if (cx.myMembership(room) !== 'join') throw new ServerError('Join the server first')
  const config = await configOf(cx, room)
  const a = await updateQueue<OnbAnswer>(cx, queue => {
    const before = queue.find(x => x.room === room)
    const picks = answers ?? before?.answers ?? {}
    const read = checkAnswers(config, picks)
    if ('problems' in read) throw new ServerError("Those answers don't fit this server's questions")
    const form = formOf(config, application ?? before?.application)
    if (!form && application !== undefined)
      throw new ServerError("Those answers don't fit this server's application")
    const next = { room, v: v ?? before?.v ?? null, answers: read.ok, ...form, at: cx.clock.now() }
    return [[...queue.filter(x => x.room !== room), next], next]
  })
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
  const q = await updateQueue<OnbAnswer[]>(cx, queue => {
    const fresh = queue.filter(a => now - a.at < QUEUE_MS)
    return [fresh.length === queue.length ? queue : fresh, fresh]
  })
  for (const a of q) {
    const st = cx.sumOf(a.room)
    if (cx.myMembership(a.room) !== 'join' || !admits(st, ik)) continue
    const config = await configOf(cx, a.room).catch(() => null)
    if (!config || !waits(st, memberRole(config, st), cx.me)) continue
    const { application, ...rest } = a
    if (await offer(cx, s, { ...rest, ...formOf(config, application) })) cx.changed(a.room)
  }
}

// Whether a moderator took the Member role from `ik`: the latest admitted assign or revoke of the
// role to them is a revoke by someone else. Every device reads it from the same events, and
// nobody but a moderator's Let in gives the role to them again.
export async function heldIn(cx: ServerCtx, room: string, role: string, ik: string) {
  return (await heldMembers(cx, room, role, ik)).has(ik)
}

async function heldMembers(cx: ServerCtx, room: string, role: string, only?: string) {
  const of = (type: 'assign' | 'revoke') =>
    cx.db.getAllFromIndex(
      'events',
      'room_type_sort',
      IDBKeyRange.bound([room, type, ''], [room, type, '￿'])
    )
  const recs = (await Promise.all([of('assign'), of('revoke')])).flat()
  const rows: [string, number, boolean, string][] = []
  for (const r of recs) {
    if (r.aseq === undefined) continue
    const c = serverWire(r).c as Record<string, unknown> | undefined
    if (typeof c?.to !== 'string' || c.role !== role || (only !== undefined && only !== c.to))
      continue
    rows.push([c.to, r.aseq, r.type === 'revoke', r.sender])
  }
  return new Set(decode<string[]>(core().serverHeld(JSON.stringify(rows))))
}

interface Waiting extends Submission {
  ik: string
  at: number
}

type WaitingStore = Record<string, Waiting[]>

const readWaiting = async (cx: ServerCtx): Promise<WaitingStore> => {
  const raw = await cx.db.get('meta', WAITING_META).catch(() => null)
  return isRecord(raw) ? (raw as WaitingStore) : {}
}

const keepWaiting = async (
  cx: ServerCtx,
  room: string,
  config: Record<string, unknown>,
  w: Waiting
) => {
  const tx = cx.db.transaction('meta', 'readwrite')
  const raw = await tx.store.get(WAITING_META)
  const all = isRecord(raw) ? (raw as WaitingStore) : {}
  const rows = all[room] ?? []
  // A rules acknowledgment from an older device knows nothing about applications.
  const kept = w.application
    ? w
    : { ...w, ...formOf(config, rows.find(x => x.ik === w.ik)?.application) }
  const list = [...rows.filter(x => x.ik !== w.ik), kept].slice(-WAITING_MAX)
  await tx.store.put({ ...all, [room]: list }, WAITING_META)
  await tx.done
  return kept
}

export interface WaitingRow {
  quarantined?: boolean
  ik: string
  state: 'pending' | 'held'
  joinedAt: number | null
  // What is left by the last answer this device got from them.
  missing: string[]
  answers: OnbAnswers
  application?: OnbApplication
}

// The same queue backs the count and the moderator's list. The signed summary is
// immutable and usually survives many presence-only updates.
const queues = new WeakMap<Summary, { role: string; ids: string[] }>()
export function waitingIds(s: Summary, role: string): string[] {
  const cached = queues.get(s)
  if (cached?.role === role) return cached.ids
  const ids = waitingMembers(s, role)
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
  const kept = new Map(
    (admits(s, cx.me) ? ((await readWaiting(cx))[room] ?? []) : []).map(w => [w.ik, w])
  )
  const now = cx.clock.now()
  const rows: WaitingRow[] = []
  const ids = waitingIds(s, role)
  if (!ids.length) return []
  const holds = await heldMembers(cx, room, role)
  const quarantine = holds.size ? await snapshots(cx, room, role) : null
  const moderator = admits(cx.sumOf(room), cx.me)
  for (const ik of ids) {
    if (!moderator && ik !== cx.me) continue
    const w = moderator ? kept.get(ik) : undefined
    const form = formOf(config, w?.application)
    const submitted = w ? { v: w.v, answers: w.answers, ...form } : null
    const held = holds.has(ik)
    rows.push({
      ik,
      state: held ? 'held' : 'pending',
      ...(held && quarantine?.[ik] ? { quarantined: true } : {}),
      joinedAt: memberOf(s, ik)?.joinTs ?? null,
      missing: held
        ? ['held']
        : (missingFor(config, s, ik, submitted, now) ?? []).map(m => String(m.kind)),
      answers: w?.answers ?? {},
      ...form,
    })
  }
  return rows.sort((a, b) => (a.joinedAt ?? 0) - (b.joinedAt ?? 0) || (a.ik < b.ik ? -1 : 1))
}

// Resolve the active role and the target under the same lock as the signed op.
// Manual approval can lift a hold. Batch approval must preserve later holds.
type Decision =
  | { kind: 'letIn' }
  | { kind: 'restore' }
  | { kind: 'batch'; role: string; before: number }
  | { kind: 'hold'; reason?: string }

const decideMember = (cx: ServerCtx, room: string, ik: string, change: Decision) =>
  cx.locked(room, async () => {
    await cx.ensureRt(room).loading
    const s = cx.sumOf(room)
    const role = memberRole(await configOf(cx, room), s)
    if (!role) throw new ServerError("This server doesn't let people in by a role")
    if (change.kind === 'hold') {
      if (!memberOf(s, ik)?.roles.includes(role)) return false
      await memberRoleNow(cx, room, ik, role, true, change.reason)
      return true
    }
    if (!stillWaiting(s, role, ik)) return false
    if (change.kind === 'restore') {
      await restoreNow(cx, room, ik, role)
      return true
    }
    if (change.kind === 'letIn' && (await snapshots(cx, room, role))[ik])
      throw new ServerError('Use Restore to release a quarantine')
    if (
      change.kind === 'batch' &&
      (role !== change.role ||
        (memberOf(s, ik)?.joinTs ?? Infinity) >= change.before ||
        (await heldIn(cx, room, role, ik)))
    )
      return false
    await memberRoleNow(cx, room, ik, role, false)
    return true
  })

export async function restore(cx: ServerCtx, room: string, ik: string) {
  await decideMember(cx, room, ik, { kind: 'restore' })
}

export async function letIn(cx: ServerCtx, room: string, ik: string) {
  await decideMember(cx, room, ik, { kind: 'letIn' })
}

export async function letInAll(cx: ServerCtx, room: string, before: number): Promise<number> {
  const role = memberRole(await configOf(cx, room), cx.sumOf(room))
  if (!role) throw new ServerError("This server doesn't let people in by a role")
  const names = (await waitingList(cx, room))
    .filter(w => w.state === 'pending' && w.joinedAt !== null && w.joinedAt < before)
    .map(w => w.ik)
  let given = 0
  for (const ik of gateBatch(names)) {
    try {
      if (await decideMember(cx, room, ik, { kind: 'batch', role, before })) given++
    } catch (error) {
      if (!(error instanceof ServerAuthorityDenied)) throw error
    }
  }
  return given
}

export async function holdMember(cx: ServerCtx, room: string, ik: string, reason?: string) {
  await decideMember(cx, room, ik, { kind: 'hold', reason })
}

const sessionCounts = new WeakMap<Session, number>()

const parseAnswers = (cx: ServerCtx, x: unknown): OnbAnswers | null => {
  if (!isRecord(x)) return null
  const { questions, choices } = cx.local.automation
  return core().serverAcceptsAnswers(JSON.stringify(x), questions, choices)
    ? (x as OnbAnswers)
    : null
}

// An answer a member who waits sent us: when we give roles here and nothing is left for them, we
// give them the Member role.
const answerFrame = obj({
  room: str(),
  v: int({ min: 0 }).optional(),
  answers: anything.optional(),
  // At most two UTF-16 code units per character. The shared validator counts
  // Unicode characters against each prompt's individual limit.
  application: record(str({ max: 2_000 }), { max: 5 })
    .refine(a => Object.keys(a).every(id => id.length > 0 && id.length <= 16), 'prompt ids')
    .optional(),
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
  const form = formOf(config, frame.v.application)
  if (!form) return reply(false)
  const submitted = { v: v ?? null, answers: read.ok, ...form }
  const left = missingFor(config, st, r.ik, submitted, cx.clock.now())
  if (left === null) return reply(false)
  if (await heldIn(cx, room, role, r.ik)) return reply(false, ['held'])
  if (!admits(cx.sumOf(room), cx.me)) return reply(false)
  if (left.length) {
    const kept = await keepWaiting(cx, room, config, {
      ik: r.ik,
      ...submitted,
      at: cx.clock.now(),
    }).catch(() => null)
    if (!kept) return reply(false)
    const remaining =
      kept.application && !submitted.application
        ? (missingFor(config, st, r.ik, kept, cx.clock.now()) ?? left)
        : left
    cx.changed(room)
    return reply(
      false,
      remaining.map(x => String(x.kind))
    )
  }
  const turn = admission(
    cx,
    room,
    r.ik,
    role,
    docs.onboarding.requirements?.author ?? null,
    submitted
  )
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
  author: string | null,
  submitted: Submission
): Turn => {
  const turn: Turn = {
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
    act: () =>
      cx.locked(room, async () => {
        await cx.ensureRt(room).loading
        const s = cx.sumOf(room)
        if (!turn.allowed(s) || !stillWaiting(s, role, ik)) return
        // An answer may wait behind a new rules version, a changed author, or a hold.
        const docs = await roomDocs(cx, room)
        if (docs.onboarding.requirements?.author !== author) return
        const config = assembled(docs)
        if (
          memberRole(config, s) !== role ||
          'problems' in checkAnswers(config, submitted.answers) ||
          !formOf(config, submitted.application)
        )
          return
        const left = missingFor(config, s, ik, submitted, cx.clock.now())
        if (left?.length !== 0 || (await heldIn(cx, room, role, ik))) return
        await memberRoleNow(cx, room, ik, role, false)
      }),
  }
  return turn
}
