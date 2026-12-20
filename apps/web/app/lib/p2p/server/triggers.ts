import * as viewsOps from './views'
import { NO_RUNS, runsHere } from '../../automation_device'
import {
  type AutoEvent,
  type AutoMember,
  componentPress,
  type Detectors,
  detectors,
  dryRun,
  localTime,
  needsProblems,
  ready,
  renderReplies,
  renderTemplate,
  gatherCard,
  scheduleNext,
  scheduleOwed,
  type Verdict,
} from '../../automation'
import { isRecord } from '../../bytes'
import { rulesOf } from '../acl/rules'
import type { Summary } from '../acl/summary'
import type { AutoDoc, Docs, Held } from '../automation_docs'
import { randomBytes } from '../canonical'
import { shownReaction, type MsgContent } from '../content'
import { serverWire, type EventRecord } from '../db'
import { readPurge } from '../purge'
import { readOf } from '../rule_guard'
import { isOwner, memberOf, permsOf } from '../state'
import { assembled, memberRole, waits } from './admission'
import { warningTarget } from './member_notes'
import { staffEvents } from './staff_safety'
import { giveawaysDue } from './giveaway_runs'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'
import { carryKit, kitActions, kitDone, type KitRun, mayCarryKit } from './kit_runs'
import {
  carryCleanup,
  cleanupActions,
  cleanupDue,
  type CleanupRun,
  mayCarryCleanup,
} from './cleanup_runs'
import {
  carryChange,
  changeActions,
  changeDone,
  type ChangeRun,
  mayCarryChange,
  togglesOf,
} from './change_runs'
import {
  effectOf,
  carryOut,
  mayCarry,
  modActions,
  nothingFor,
  type ModRun,
} from './moderation_runs'
import {
  believedDoc,
  carryPost,
  mayCarryPost,
  postActions,
  postDone,
  rendersLocally,
  type PostRun,
  varsOf,
} from './post_runs'
import { keepNotice } from './notices'
import { cardSlot, type CardRef } from './card_posts'
import {
  fileReport,
  reportDone,
  mayReport,
  reportActions,
  reportId,
  type ReportAbout,
} from './reports'
import { keepRun } from './run_log'
import { sendAutomation, webhookActions } from './out_hooks'
import { aimedAt, type Aimed, pressOf } from './press_runs'
import { argsHold, cmdOf, commandEvent, commandsOf, type RoomCommand } from './command_runs'
import { carry, type Carried, managesHere, take, type Taken, type Turn } from './runner'
import { countersFor, deriveCounters, hasCounters } from './counter_runs'

// The events of a P2P server as its automations read them, from the records this device admits,
// and the device's part in running them: each event is observed once by the device's detector
// windows, every live automation doc is evaluated on it by the shared rules, and a doc it fires
// goes to `take`, where the members online who run automations take turns.

// An event and a key that names it alike on every device.
export interface Keyed {
  key: string
  event: AutoEvent
  counters?: import('../../automation').CounterValues
}

// What mapping reads besides the records: the room's state, the Member role of its onboarding,
// and the events records point at.
export interface Lookup {
  s: Summary
  memberRole: string | null
  name: (ik: string) => string
  target: (id: string) => Promise<EventRecord | undefined>
  reactions: (msg: EventRecord) => Promise<Record<string, number>>
  hidden: (id: string) => boolean
  // Whether a message is a guest's post through a bridge of the room, as this device shows it.
  guest?: (id: string) => boolean
  // The automation doc a message says a runner posted it for, when this device believes it.
  believed?: (r: EventRecord) => string | null
  // The doc and action of a runner post whose components a press aims at.
  aimed?: (r: EventRecord) => Aimed | null
  // The command of the room's docs called `name`.
  command?: (name: string) => RoomCommand | null
}

const PENDING = 1
const seconds = (ms: number) => Math.floor(ms / 1000)

const AUDIT: Record<string, string> = {
  kick: 'member.kick',
  ban: 'member.ban',
  unban: 'member.unban',
  assign: 'role.assign',
  revoke: 'role.unassign',
  role_create: 'role.create',
  role_bits: 'role.update',
  role_meta: 'role.update',
  role_move: 'role.reorder',
  role_del: 'role.delete',
  chperm: 'channel.perm_set',
  settings: 'server.update',
  code: 'access.invite_code',
}

const LEFT: Record<string, { kicked: boolean; banned: boolean }> = {
  leave: { kicked: false, banned: false },
  kick: { kicked: true, banned: false },
  ban: { kicked: false, banned: true },
}

const contentOf = (r: EventRecord): Record<string, unknown> => {
  const c = serverWire(r).c
  return isRecord(c) ? c : {}
}

const str = (x: unknown) => (typeof x === 'string' ? x : undefined)

export const memberFacts = (l: Lookup, ik: string): AutoMember => {
  const m = memberOf(l.s, ik)
  const joined = m?.m === 'join' && m.joinTs !== undefined ? seconds(m.joinTs) : undefined
  return {
    name: ik,
    display: l.name(ik),
    roles: m?.m === 'join' ? [...m.roles] : [],
    bits: permsOf(l.s, ik),
    ...(joined !== undefined ? { joined_at: joined } : {}),
    ...(waits(l.s, l.memberRole, ik) ? { gate: PENDING } : {}),
  }
}

const spot = (s: Summary, ch: string) => {
  const cat = s.chcats[ch]?.cat
  return { channel: ch, ...(cat ? { category: cat } : {}) }
}

const mentionsOf = (m: MsgContent) => [
  ...(Array.isArray(m.mentions) ? m.mentions.filter(x => typeof x === 'string') : []),
  ...(Array.isArray(m.roles) ? m.roles.filter(x => typeof x === 'string').map(r => `r${r}`) : []),
  ...(m.everyone === true ? ['everyone'] : []),
  ...(m.here === true ? ['here'] : []),
]

const shownMessage = (l: Lookup, r: EventRecord | undefined): r is EventRecord =>
  !!r &&
  r.type === 'msg' &&
  !!r.chan &&
  r.disappearAt === undefined &&
  !r.redacted &&
  !r.purged &&
  !l.hidden(r.id)

// The events of records just stored. A guest's post through a bridge of the room is a message
// no member sent, which only guards read; one a member signed for a guest stays theirs. Records
// this device doesn't show, and kinds and fields no trigger reads are passed over.
export async function autoEvents(recs: readonly EventRecord[], l: Lookup): Promise<Keyed[]> {
  const out: Keyed[] = []
  const add = (key: string, event: AutoEvent) => out.push({ key: `${event.kind}\n${key}`, event })
  for (const r of recs) {
    const at = seconds(r.effTs)
    const c = contentOf(r)
    if (r.layer !== 'c') {
      if (r.aseq === undefined) continue
      const to = str(c.to)
      const by = r.sender
      const audit = AUDIT[r.type]
      if (r.type === 'join')
        add(r.id, {
          kind: 'member_joined',
          at,
          member: memberFacts(l, r.sender),
          ...(str(c.code) ? { via: 'link' } : {}),
        })
      else if (r.type in LEFT) {
        const who = r.type === 'leave' ? r.sender : to
        if (who)
          add(r.id, {
            kind: 'member_left',
            at,
            member: memberFacts(l, who),
            ...(who !== by ? { by } : {}),
            ...LEFT[r.type],
          })
      } else if ((r.type === 'assign' || r.type === 'revoke') && to && str(c.role)) {
        const role = c.role as string
        const admitted = r.type === 'assign' && role === l.memberRole
        add(r.id, {
          kind: admitted ? 'member_admitted' : r.type === 'assign' ? 'role_added' : 'role_removed',
          at,
          member: memberFacts(l, to),
          ...(admitted ? {} : { role }),
          by,
        })
      } else if (r.type === 'profile')
        add(r.id, { kind: 'profile_updated', at, member: memberFacts(l, r.sender) })
      if (audit)
        add(`${r.id}\naudit`, {
          kind: 'audit_entry',
          at,
          action: audit,
          by,
          ...(to ? { member: memberFacts(l, to) } : {}),
        })
      continue
    }
    if (r.disappearAt !== undefined || r.redacted || r.purged || l.hidden(r.id)) continue
    if (r.type === 'member_warn') {
      const to = warningTarget(l.s, r)
      if (to && !l.guest?.(r.id))
        add(r.id, {
          kind: 'audit_entry',
          action: 'member.warn',
          by: r.sender,
          at,
          member: memberFacts(l, to),
        })
      continue
    }
    if (r.type === 'msg' && r.chan) {
      const m = c as unknown as MsgContent
      if (typeof m.body !== 'string') continue
      const guest = 'g' in c && (l.guest?.(r.id) ?? false)
      const auto = m.hook === undefined && !guest ? (l.believed?.(r) ?? null) : null
      add(r.id, {
        kind: 'message_sent',
        at,
        ...spot(l.s, r.chan),
        ...(auto === null && !guest ? { member: memberFacts(l, r.sender) } : {}),
        author: guest
          ? { kind: 'guest' }
          : m.hook !== undefined
            ? { kind: 'webhook' }
            : auto !== null
              ? { kind: 'automation', id: auto }
              : { kind: 'member' },
        message: r.id,
        content: {
          text: readOf(m),
          mentions: mentionsOf(m),
          attachments: Array.isArray(m.att) ? m.att.length : 0,
          poll: m.poll !== undefined,
          reply: typeof m.reply === 'string',
          thread: !!(r.thread ?? m.thread),
        },
      })
    } else if (r.type === 'edit' && typeof c.body === 'string' && str(c.target)) {
      const t = await l.target(c.target as string)
      if (!shownMessage(l, t) || t.sender !== r.sender) continue
      const m = contentOf(t) as unknown as MsgContent
      if ('g' in m || (cardSlot(t) && l.believed?.(t))) continue
      add(r.id, {
        kind: 'message_edited',
        at,
        ...spot(l.s, t.chan as string),
        member: memberFacts(l, t.sender),
        message: t.id,
        content: {
          text: readOf({ body: c.body, fwd: m.fwd, poll: m.poll }),
          mentions: mentionsOf(m),
          attachments: Array.isArray(m.att) ? m.att.length : 0,
          poll: m.poll !== undefined,
          reply: typeof m.reply === 'string',
          thread: !!(t.thread ?? m.thread),
        },
      })
    } else if (r.type === 'redact' && str(c.target)) {
      const t = await l.target(c.target as string)
      if (!t || t.type !== 'msg' || !t.chan) continue
      add(r.id, {
        kind: 'message_deleted',
        at,
        ...spot(l.s, t.chan),
        member: memberFacts(l, t.sender),
        message: t.id,
        ...(t.sender !== r.sender ? { by: r.sender } : {}),
      })
    } else if (r.type === 'purge' && r.chan) {
      for (const id of readPurge(c)?.ids ?? []) {
        const t = await l.target(id)
        add(`${r.id}\n${id}`, {
          kind: 'message_deleted',
          at,
          ...spot(l.s, r.chan),
          ...(t?.type === 'msg' ? { member: memberFacts(l, t.sender) } : {}),
          message: id,
          by: r.sender,
        })
      }
    } else if (r.type === 'cmd' && r.chan) {
      const cmd = cmdOf(c)
      const command = cmd && l.command?.(cmd.name)
      if (!cmd || !command || !argsHold(l.s, r.sender, command.args, cmd.args)) continue
      add(r.id, {
        ...commandEvent(l.s, l.name, r.sender, r.chan, command, cmd.args, at),
        member: memberFacts(l, r.sender),
      })
    } else if (r.type === 'press' && r.chan) {
      const p = pressOf(c)
      if (!p || p.want !== undefined) continue
      const t = await l.target(p.target)
      if (!shownMessage(l, t) || t.chan !== r.chan) continue
      const aimed = l.aimed?.(t)
      if (!aimed) continue
      const member = memberFacts(l, r.sender)
      const got = componentPress(
        aimed.doc.doc.body,
        aimed.aid,
        p.cid,
        p.values ?? [],
        member.roles ?? []
      )
      if (got.pressed.kind !== 'run') continue
      add(r.id, {
        kind: 'component',
        at,
        ...spot(l.s, r.chan),
        member,
        message: t.id,
        component: p.cid,
        values: got.pressed.values ?? [],
      })
    } else if (r.type === 'react' && typeof c.on === 'boolean' && shownReaction(c)) {
      const t = await l.target(str(c.target) ?? '')
      if (!shownMessage(l, t) || t.chan !== r.chan) continue
      add(r.id, {
        kind: c.on ? 'reaction_added' : 'reaction_removed',
        at,
        ...spot(l.s, t.chan as string),
        member: memberFacts(l, r.sender),
        message: t.id,
        emoji: c.key as string,
        content: { reactions: await l.reactions(t) },
      })
    }
  }
  return out
}

// A report a moderator's device took (`greport`).
export const reportEvent = (
  l: Lookup,
  id: string,
  from: string,
  reason: string,
  atMs: number,
  auto?: string
): Keyed => ({
  key: `report_filed\n${id}`,
  event: {
    kind: 'report_filed',
    at: seconds(atMs),
    ...(auto ? { cause: [auto] } : { member: memberFacts(l, from) }),
    reason,
  },
})

// What one run carried out on this device.
export interface AutomationRan {
  automation: string
  event: string
  verdict: Verdict
  carried: { aid: string; kind: string; carried: Carried }[]
}

const actionsOf = (body: Record<string, unknown>) =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    isRecord(a) && typeof a.type === 'string' && typeof a.aid === 'string'
      ? [{ aid: a.aid, kind: a.type }]
      : []
  )

const DRAWS = 10
const draws = () => [...randomBytes(DRAWS)].map(b => b % 100)

// Whether the doc's author and this runner both hold what its actions need, and may both carry
// out each moderation action, each post and each change on the event (`mayCarry`,
// `mayCarryPost`, `mayCarryChange`).
const allowedOf =
  (
    doc: Held<AutoDoc>,
    me: string,
    run: (s: Summary) => ModRun,
    post: (s: Summary) => PostRun,
    change: (s: Summary) => ChangeRun,
    clean: (s: Summary) => CleanupRun,
    kit: (s: Summary) => KitRun
  ) =>
  (s: Summary) => {
    const body = doc.doc.body
    const rules = rulesOf(s.rules)
    const covers = (ik: string) =>
      isOwner(s, ik) ||
      needsProblems(body, {
        rules,
        textChannels: [],
        voiceChannels: [],
        categories: [],
        roles: {},
        ownerBits: permsOf(s, ik),
        views: [],
      }).length === 0
    const r = run(s)
    const p = post(s)
    const c = change(s)
    const k = clean(s)
    const t = kit(s)
    return (
      covers(doc.author) &&
      covers(me) &&
      modActions(body).every(a => nothingFor(r, a) || mayCarry(r, a)) &&
      postActions(body).every(a => mayCarryPost(p, a)) &&
      changeActions(body, c.event).every(a => mayCarryChange(c, a)) &&
      cleanupActions(body).every(a => mayCarryCleanup(k, a)) &&
      kitActions(body).every(a => mayCarryKit(t, a))
    )
  }

// What a turn needs to know besides the doc and the event: the onboarding Member role, who
// wrote the event's message and where it is, and the room's docs.
export interface TurnFacts {
  memberRole: string | null
  writer?: string
  message?: { id: string; chan: string; thread?: string }
  docs?: Docs
}

// The turn of a doc that an event fired.
export const turnOf = (
  cx: ServerCtx,
  room: string,
  doc: Held<AutoDoc>,
  e: Keyed,
  verdict: Verdict,
  facts: TurnFacts = { memberRole: null }
): Turn => {
  const actions = actionsOf(doc.doc.body)
  const reports = reportActions(doc.doc.body)
  const hooks = webhookActions(doc.doc.body)
  const about: ReportAbout | null = facts.message
    ? { kind: 'message', id: facts.message.id, ch: facts.message.chan }
    : e.event.member
      ? { kind: 'member', ik: e.event.member.name }
      : null
  const idOf = (aid: string) => reportId(room, doc.doc.id, e.key, aid)
  const mods = modActions(doc.doc.body)
  const posts = postActions(doc.doc.body)
  const changes = changeActions(doc.doc.body, e.event)
  const cleanups = cleanupActions(doc.doc.body)
  const kits = kitActions(doc.doc.body)
  const toggles = togglesOf(cx.sumOf(room), changes, e.event.member?.name)
  const docs: Docs = facts.docs ?? { autos: [doc], onboarding: {} }
  const options = doc.doc.body.options
  const run = (s: Summary): ModRun => ({
    s,
    author: doc.author,
    me: cx.me,
    now: cx.clock.now(),
    event: e.event,
    memberRole: facts.memberRole,
    staffOp: e.event.kind === 'staff_action_rate' ? e.key.split('\n')[1] : undefined,
    writer: facts.writer,
  })
  const tz = str(doc.doc.body.tz)
  const gathered: CardRef[] = []
  const post = (s: Summary): PostRun => ({
    gathered,
    tz,
    s,
    author: doc.author,
    me: cx.me,
    doc: doc.doc.id,
    event: e.event,
    eventKey: e.key,
    ...(facts.message ? { message: facts.message } : {}),
  })
  const change = (s: Summary): ChangeRun => ({
    memberRole: facts.memberRole,
    tz,
    s,
    author: doc.author,
    me: cx.me,
    doc: doc.doc.id,
    event: e.event,
    toggles,
  })
  const clean = (s: Summary): CleanupRun => ({
    s,
    author: doc.author,
    me: cx.me,
    doc: doc.doc.id,
    now: cx.clock.now(),
  })
  const kit = (s: Summary): KitRun => ({
    s,
    docs,
    author: doc.author,
    me: cx.me,
    doc: doc.doc.id,
    body: doc.doc.body,
    event: e.event,
    eventKey: e.key,
  })
  return {
    room,
    event: `${e.key}\n${doc.doc.id}`,
    ...(posts.some(p => p.kind === 'alert' || p.kind === 'log')
      ? { order: JSON.stringify([doc.doc.id, Math.floor(e.event.at / 60)]) }
      : {}),
    authors: [doc.author],
    automation: doc.doc.id,
    locked: isRecord(options) && options.locked === true,
    pausable: true,
    moderation: mods.length > 0 || changes.some(a => a.kind === 'pause_joins'),
    allowed: s =>
      allowedOf(doc, cx.me, run, post, change, clean, kit)(s) &&
      (!reports.length || !about || mayReport(s, doc, cx.me, about)),
    eligible: managesHere,
    done: async s => {
      if (hooks.some(h => s.hooksOut[h.hook]?.keeper === cx.me)) return false
      for (const report of reports) {
        if (!(await reportDone(cx, room, doc.doc.id, await idOf(report.aid)))) return false
      }
      if (
        !mods.length &&
        !posts.length &&
        !changes.length &&
        !cleanups.length &&
        !kits.length &&
        !reports.length
      )
        return false
      for (const a of mods) if (!(await effectOf(cx, run(s), room, a))) return false
      for (const a of posts) if (!(await postDone(cx, room, docs, post(s), a))) return false
      for (const a of changes) if (!changeDone(cx, room, change(s), a)) return false
      for (const a of cleanups) if ((await cleanupDue(cx, room, clean(s), a)).length) return false
      for (const a of kits) if (!(await kitDone(cx, room, kit(s), a))) return false
      return true
    },
    act: async () => {
      // Capture evidence before a block redacts the message. If filing fails, the
      // moderation action still runs and the run log records both outcomes.
      const carried: AutomationRan['carried'] = []
      for (const report of reports) {
        const note = renderTemplate(report.note, varsOf(cx, room, cx.sumOf(room), e.event, tz))
        const result = about
          ? await fileReport(cx, room, doc, about, report, await idOf(report.aid), note).catch(
              (): Carried => 'failed'
            )
          : 'skipped'
        if (result === 'done' && about) {
          const id = about.kind === 'message' ? about.id : await idOf(report.aid)
          const key = JSON.stringify([
            'report',
            Math.floor(e.event.at / 60),
            e.event.channel,
            e.event.member?.name,
          ])
          gathered.push({ key, id, count: 0, cap: gatherCard(0, true, '', 1, '', 1).ids })
        }
        carried.push({ aid: report.aid, kind: 'report', carried: result })
      }
      for (const a of actions) {
        if (carry(a.kind) === 'report') continue
        const hook = hooks.find(h => h.aid === a.aid)
        if (hook) {
          carried.push({ ...a, carried: await sendAutomation(cx, room, doc, e, hook) })
          continue
        }
        const mod = mods.find(m => m.aid === a.aid)
        const posted = posts.find(p => p.aid === a.aid)
        const changed = changes.find(c => c.aid === a.aid)
        const cleaned = cleanups.find(c => c.aid === a.aid)
        const kept = kits.find(k => k.aid === a.aid)
        const how: Carried = mod
          ? await carryOut(cx, room, run(cx.sumOf(room)), mod, doc.doc.id)
          : posted
            ? await carryPost(cx, room, docs, post(cx.sumOf(room)), posted)
            : changed
              ? await carryChange(cx, room, change(cx.sumOf(room)), changed)
              : cleaned
                ? await carryCleanup(cx, room, clean(cx.sumOf(room)), cleaned)
                : kept
                  ? await carryKit(cx, room, kit(cx.sumOf(room)), kept)
                  : carry(a.kind) === 'local'
                    ? 'done'
                    : carry(a.kind) === 'unknown'
                      ? 'unknown'
                      : 'not_built'
        carried.push({ ...a, carried: how })
      }
      const ran = { automation: doc.doc.id, event: e.key, verdict, carried }
      keepRun(cx, room, ran, gathered)
      cx.deps.automationRan?.(room, ran)
    },
  }
}

interface TriggerState {
  d: Detectors
  // The windows the `notify` actions of this device's member are evaluated on, which no runner
  // shares.
  n: Detectors | null
  docs: Map<string, { mark: string; docs: Docs }>
  // `join_rate` events and schedule slots this device fired, by room: each at most once.
  rated: Map<string, string[]>
  // The scheduled docs this device looked at, by room and doc: the version it saw and its
  // first slot after that look. Nothing new is owed before then.
  slots: Map<string, { saved: string; next: number | null }>
}

const states = new WeakMap<object, TriggerState>()
const RATED_KEPT = 64

const stateOf = (cx: ServerCtx): TriggerState => {
  let st = states.get(cx)
  if (!st) {
    st = { d: detectors(), n: null, docs: new Map(), rated: new Map(), slots: new Map() }
    states.set(cx, st)
  }
  return st
}

const docCount = (cx: ServerCtx, room: string, kind: string) =>
  cx.db.countFromIndex(
    'events',
    'room_type_sort',
    IDBKeyRange.bound([room, kind, ''], [room, kind, '￿'])
  )

// The docs that apply, read again when the room's ACL state or its docs changed.
const docsOf = async (cx: ServerCtx, st: TriggerState, room: string, autos: number) => {
  const mark = `${cx.sumOf(room).count}:${autos}:${await docCount(cx, room, 'onb')}`
  const kept = st.docs.get(room)
  if (kept?.mark === mark) return kept.docs
  const docs = await roomDocs(cx, room)
  st.docs.set(room, { mark, docs })
  return docs
}

const lookupOf = async (cx: ServerCtx, room: string, docs: Docs, recs: readonly EventRecord[]) => {
  const s = cx.sumOf(room)
  const content = recs.filter(r => r.layer === 'c' && !r.redacted && !r.purged)
  const shown = content.length
    ? await cx.host.display(
        room,
        content.map(r => r.id)
      )
    : []
  const hidden = new Set(content.filter((_, i) => shown[i]?.hidden).map(r => r.id))
  const guests = new Set(content.filter((_, i) => shown[i]?.guest).map(r => r.id))
  const role = memberRole(assembled(docs), s)
  const commands = commandsOf(docs)
  const look: Lookup = {
    s,
    memberRole: role,
    name: ik => cx.nameOf(ik, room),
    target: async id => {
      const t = await cx.db.get('events', id)
      return t && t.room === room ? t : undefined
    },
    reactions: async msg => {
      const [row] = await viewsOps.rows(cx, room, [msg])
      return Object.fromEntries((row?.reactions ?? []).map(x => [x.key, x.count]))
    },
    hidden: id => hidden.has(id),
    guest: id => guests.has(id),
    believed: r => believedDoc(s, docs, r)?.doc.id ?? null,
    aimed: r => aimedAt(s, docs, r),
    command: name => commands.find(c => c.name === name) ?? null,
  }
  return look
}

const firstTime = (st: TriggerState, room: string, key: string) => {
  const seen = st.rated.get(room) ?? []
  if (seen.includes(key)) return false
  st.rated.set(room, [...seen, key].slice(-RATED_KEPT))
  return true
}

// Evaluates every live doc of the room on one event and takes a turn on each it fires. With
// `once`, each doc takes a turn on the event's key at most once on this device.
async function fire(
  cx: ServerCtx,
  st: TriggerState,
  room: string,
  docs: Docs,
  e: Keyed,
  once = false
): Promise<Taken[]> {
  const s = cx.sumOf(room)
  const rules = s.rules
  const taken: Promise<Taken>[] = []
  const msg = e.event.message ? await cx.db.get('events', e.event.message) : undefined
  const here = msg && msg.room === room && msg.chan ? msg : undefined
  const facts: TurnFacts = {
    memberRole: memberRole(assembled(docs), s),
    docs,
    ...(msg && msg.room === room ? { writer: msg.sender } : {}),
    ...(here
      ? {
          message: {
            id: here.id,
            chan: here.chan as string,
            ...(here.thread ? { thread: here.thread } : {}),
          },
        }
      : {}),
  }
  for (const doc of docs.autos) {
    const body = doc.doc.body
    if (rendersLocally(body) || actionsOf(body).every(a => carry(a.kind) === 'local')) continue
    const verdict = st.d.fires(room, {
      id: doc.doc.id,
      body,
      rules,
      event: e.event,
      draws: draws(),
      local: localTime(typeof body.tz === 'string' ? body.tz : 'UTC', e.event.at),
      counters: e.counters,
    })
    if (!verdict.fires) continue
    const turn = turnOf(cx, room, doc, e, verdict, facts)
    if (!once || firstTime(st, room, turn.event)) taken.push(take(cx, turn))
  }
  return Promise.all(taken)
}

// The automation docs of `room` when this device runs automations there, with its state. A
// room without automation docs costs one count and never loads the shared rules.
const running = async (cx: ServerCtx, room: string) => {
  const s = cx.sumOf(room)
  if (s.upgraded || s.rules === null) return null
  if (!runsHere(cx.deps.automations?.() ?? NO_RUNS, room, managesHere(s, cx.me))) return null
  const autos = await docCount(cx, room, 'auto')
  if (!autos) return null
  await ready()
  const st = stateOf(cx)
  const docs = await docsOf(cx, st, room, autos)
  return docs.autos.length ? { st, docs } : null
}

const projectionOf = (
  cx: ServerCtx,
  room: string,
  docs: Docs,
  fresh: Keyed[],
  records: readonly EventRecord[]
) =>
  deriveCounters(cx, room, docs, fresh, records, async page =>
    autoEvents(page, await lookupOf(cx, room, docs, page))
  )

// Reading a leaderboard requires no runner rights.
export async function roomCounters(cx: ServerCtx, room: string, docs: Docs) {
  return (await projectionOf(cx, room, docs, [], [])).values
}

async function withCounters(
  cx: ServerCtx,
  room: string,
  docs: Docs,
  look: Lookup,
  fresh: Keyed[],
  records: readonly EventRecord[]
): Promise<Keyed[]> {
  if (!hasCounters(docs)) return fresh
  const projection = await projectionOf(cx, room, docs, fresh, records)
  const changes = projection.changes.map(({ key, event }) => ({
    key,
    event: event.member ? { ...event, member: memberFacts(look, event.member.name) } : event,
  }))
  return [...fresh, ...changes].map(e => ({ ...e, counters: countersFor(projection, e) }))
}

// Runs the automations of `room` on events this device just took, when it runs automations
// there.
export async function runEvents(
  cx: ServerCtx,
  room: string,
  events: (look: Lookup) => Promise<Keyed[]>,
  recs: readonly EventRecord[] = []
): Promise<Taken[]> {
  const live = await running(cx, room)
  if (!live) return []
  const { st, docs } = live
  const look = await lookupOf(cx, room, docs, recs)
  const taken: Promise<Taken[]>[] = []
  const fresh = await events(look)
  for (const { id, by, ...event } of await staffEvents(cx, room, docs, recs)) {
    if (isOwner(look.s, by)) continue
    fresh.push({
      key: `staff_action_rate\n${id}`,
      event: { kind: 'staff_action_rate', by, ...event, member: memberFacts(look, by) },
    })
  }
  const batch = await withCounters(cx, room, docs, look, fresh, recs)
  const rateDocs = docs.autos.filter(
    a => isRecord(a.doc.body.trigger) && a.doc.body.trigger.type === 'join_rate'
  )
  for (const e of batch) {
    st.d.observe(room, e.event)
    taken.push(fire(cx, st, room, docs, e))
    if (e.event.kind !== 'member_joined' || !rateDocs.length) continue
    const rates = st.d.joinRates(
      room,
      e.event.at,
      rateDocs.map(a => a.doc.body)
    )
    for (const rate of rates)
      taken.push(
        fire(
          cx,
          st,
          room,
          { ...docs, autos: rateDocs },
          { key: `join_rate\n${rate.key}`, event: rate.event },
          true
        )
      )
  }
  return (await Promise.all(taken)).flat()
}

// The slot of a scheduled doc that this device owes at `now` and has not looked at yet. A doc's
// schedule counts from when the doc was saved, so no slot before it is owed.
const owedSlot = async (
  cx: ServerCtx,
  st: TriggerState,
  room: string,
  doc: Held<AutoDoc>,
  now: number
): Promise<number | null> => {
  const trigger = doc.doc.body.trigger
  if (!isRecord(trigger) || trigger.type !== 'schedule') return null
  const tz = typeof doc.doc.body.tz === 'string' ? doc.doc.body.tz : 'UTC'
  const key = `${room}\n${doc.doc.id}`
  const kept = st.slots.get(key)
  if (kept?.saved === doc.event && (kept.next === null || now < kept.next)) return null
  const saved = await cx.db.get('events', doc.event)
  if (!saved) return null
  const owed = scheduleOwed(trigger.schedule, tz, seconds(saved.effTs), now)
  st.slots.set(key, { saved: doc.event, next: scheduleNext(trigger.schedule, tz, now) })
  return owed
}

// Takes a turn on each schedule slot of `room` that is owed, when this device runs automations
// there: the slot's event goes to its doc alone, once on this device. Called on every tick.
export async function runSlots(cx: ServerCtx, room: string): Promise<Taken[]> {
  const live = await running(cx, room)
  if (!live) return []
  const now = seconds(cx.clock.now())
  const taken: Promise<Taken[]>[] = [giveawaysDue(cx, room, live.docs)]
  for (const doc of live.docs.autos) {
    const slot = await owedSlot(cx, live.st, room, doc, now)
    if (slot === null) continue
    taken.push(
      fire(
        cx,
        live.st,
        room,
        { ...live.docs, autos: [doc] },
        { key: `schedule\n${slot}`, event: { kind: 'schedule', at: slot } },
        true
      )
    )
  }
  return (await Promise.all(taken)).flat()
}

const notifyActions = (body: Record<string, unknown>) =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    isRecord(a) && a.type === 'notify' && typeof a.aid === 'string' && typeof a.text === 'string'
      ? [{ aid: a.aid, text: a.text }]
      : []
  )

// Shows this device's member what the `notify` actions of the room's automations say on events
// about them, in the event's channel: each doc is evaluated here alone, and nothing is signed.
export async function runNotices(
  cx: ServerCtx,
  room: string,
  recs: readonly EventRecord[],
  own = false
) {
  const s = cx.sumOf(room)
  if (!recs.length || s.upgraded || s.rules === null) return
  const autos = await docCount(cx, room, 'auto')
  if (!autos) return
  await ready()
  const st = stateOf(cx)
  const docs = await docsOf(cx, st, room, autos)
  const notifying = docs.autos.filter(a => notifyActions(a.doc.body).length > 0)
  const ownHooks = own ? docs.autos.filter(a => webhookActions(a.doc.body).length > 0) : []
  if (!notifying.length && !hasCounters(docs) && !ownHooks.length) return
  const look = await lookupOf(cx, room, docs, recs)
  const fresh = await autoEvents(recs, look)
  const batch = await withCounters(cx, room, docs, look, fresh, recs)
  if (own && runsHere(cx.deps.automations?.() ?? NO_RUNS, room, managesHere(s, cx.me))) {
    for (const e of batch) {
      if (e.event.kind === 'counter_reached') await fire(cx, st, room, docs, e, true)
      else if (ownHooks.length) await fire(cx, st, room, { ...docs, autos: ownHooks }, e, true)
    }
  }
  st.n ??= detectors()
  for (const e of batch) {
    const ch = e.event.channel
    // Commands already return their private reply to the requesting device.
    if (e.event.kind === 'command' || e.event.member?.name !== cx.me || !ch) continue
    for (const doc of notifying) {
      const body = doc.doc.body
      const verdict = st.n.fires(room, {
        id: doc.doc.id,
        body,
        rules: s.rules,
        event: e.event,
        draws: draws(),
        local: localTime(typeof body.tz === 'string' ? body.tz : 'UTC', e.event.at),
        counters: e.counters,
      })
      if (!verdict.fires) continue
      const vars = varsOf(cx, room, s, e.event, body.tz)
      for (const a of notifyActions(body))
        keepNotice(cx, room, {
          id: `${e.key}\n${doc.doc.id}\n${a.aid}`,
          channel: ch,
          ...renderReplies([a.text], vars),
          from: typeof body.name === 'string' && body.name ? body.name : doc.doc.id,
          at: cx.clock.now(),
        })
    }
  }
}

// What doc `body` would do on `event` in `room` as this device's member would save it, with
// nothing done (`dryRun`): the member's facts read from the room as it is now.
export async function tryDoc(cx: ServerCtx, room: string, body: unknown, event: AutoEvent) {
  await ready()
  const s = cx.sumOf(room)
  const docs = await roomDocs(cx, room)
  const look = await lookupOf(cx, room, docs, [])
  const member = event.member?.name
  const tz = isRecord(body) && typeof body.tz === 'string' ? body.tz : 'UTC'
  return dryRun({
    id: 'try',
    body,
    rules: s.rules,
    event: member ? { ...event, member: memberFacts(look, member) } : event,
    draws: draws(),
    local: localTime(tz, event.at),
    ownerBits: permsOf(s, cx.me),
  })
}

// Records just stored.
export const runStored = (cx: ServerCtx, room: string, recs: readonly EventRecord[]) =>
  recs.length ? runEvents(cx, room, look => autoEvents(recs, look), recs) : Promise.resolve([])
