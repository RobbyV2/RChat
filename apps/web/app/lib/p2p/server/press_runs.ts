import * as messagesOps from './messages'
import * as admission from './admission'
import { NO_RUNS, runsHere } from '../../automation_device'
import {
  applyWant,
  type CausalPress,
  componentPress,
  postComponents,
  latestPressId,
  opCap,
  type PanelMode,
  ready,
  stable,
  type Want,
} from '../../automation'
import { isRecord } from '../../bytes'
import { arr, choice, obj, opt, str, union } from '../../schema'
import { canView } from '../acl/rules'
import type { Summary } from '../acl/summary'
import type { AutoDoc, Held } from '../automation_docs'
import { lockedDoc } from '../automation_docs'
import { mayRun, needsOf, pressLive, selfService, type Standing } from '../automation_runner'
import { pressCauseOf } from '../automation_via'
import { serverWire, type EventRecord } from '../db'
import { orderedDeps } from './chain_order'
import { chanFactsOf, memberOf, permsOf, rankOf, roleRank } from '../state'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'
import { believedDoc, postActions, slotField } from './post_runs'
import { redact, send } from './messages'
import * as rolesOps from './roles'
import { assignRole, revokeRole } from './roles'
import { cardHasSingleEntry, cardSlot } from './card_posts'
import { ServerError } from './types'
import { managesHere, take, type Taken, type Turn } from './runner'
import {
  giveawayOf,
  giveawayPost,
  giveawayState,
  postGiveaway,
  pressGiveaway,
} from './giveaway_runs'
import { giveawayButtons } from '../../giveaway'

// Presses on the buttons and menus of runner posts. A press names the post, the component and,
// for a role, the state the presser wants; the runners bring the presser's roles to the want of
// their latest press in causal order once it has stood for a moment, at most ten role ops an
// hour per member and post, each op naming the press it answers. A press that runs automations
// is an event of its own (`triggers.ts`).

const ID = str({ min: 1, max: 128 })
const pressShape = obj({
  target: ID,
  cid: str({ min: 1, max: 32 }),
  want: opt(union(choice('on', 'off'), arr(str({ max: 128 }), { max: 25 }))),
  values: opt(arr(str({ max: 32 }), { max: 25 })),
})
export interface PressContent {
  target: string
  cid: string
  want?: Want
  values?: string[]
}

// A press as its content says, read at the edge; null for a malformed one.
export const pressOf = (c: unknown): PressContent | null => {
  const read = pressShape.parse(c)
  return read.ok ? (read.value as PressContent) : null
}

const contentOf = (r: EventRecord): Record<string, unknown> => {
  const c = serverWire(r).c
  return isRecord(c) ? c : {}
}

// The automation doc and the action of a runner post whose components a press aims at.
export interface Aimed {
  doc: Held<AutoDoc>
  aid: string
}

export const aimedAt = (s: Summary, docs: Parameters<typeof believedDoc>[1], t: EventRecord) => {
  const doc = believedDoc(s, docs, t)
  const slot = slotField(contentOf(t))
  if (!doc || slot === null) return null
  const aid = slot.slice(slot.lastIndexOf(':') + 1)
  return aid ? { doc, aid } : null
}

const heldBy = (s: Summary, ik: string) => {
  const m = memberOf(s, ik)
  return m?.m === 'join' ? [...m.roles] : []
}

const modeOf = (body: Record<string, unknown>): PanelMode => {
  const kit = body.kit
  if (isRecord(kit) && kit.kit === 'role_panel' && isRecord(kit.mode))
    return kit.mode as unknown as PanelMode
  return { kind: 'toggle' }
}

const mayGiveOf = (body: Record<string, unknown>, role: string) => {
  const kit = body.kit
  return (
    isRecord(kit) &&
    kit.kit === 'role_panel' &&
    Array.isArray(kit.roles) &&
    kit.roles.some(r => isRecord(r) && r.role === role && r.may_give === true)
  )
}

// Posts the role panel of doc `doc` from this device: a runner post in the channel its
// `post_panel` names, whose slot ends with the action, then redacts the panel posts this device
// made for the doc before.
export async function postPanel(cx: ServerCtx, room: string, doc: string) {
  const held = (await roomDocs(cx, room)).autos.find(a => a.doc.id === doc && !a.doc.gone)
  const body = held?.doc.body
  const actions = Array.isArray(body?.actions) ? body.actions : []
  const giveaway = body && giveawayOf(body)
  if (held && giveaway) {
    const post = actions.find(a => isRecord(a) && a.type === 'post_giveaway')
    if (isRecord(post) && typeof post.aid === 'string')
      return postGiveaway(cx, room, held, post.aid, giveaway)
  }
  const act = actions.find(a => isRecord(a) && a.type === 'post_panel')
  const kit = body?.kit
  if (!held || !isRecord(act) || typeof act.aid !== 'string' || typeof act.channel !== 'string')
    throw new ServerError('This automation has no role panel to post')
  if (!isRecord(kit) || kit.kit !== 'role_panel')
    throw new ServerError('This automation has no role panel to post')
  const ch = act.channel
  const head = `${doc}:panel:`
  const range = IDBKeyRange.bound([room, ch, ''], [room, ch, '\uffff'])
  const before = (await cx.db.getAllFromIndex('events', 'room_chan_sort', range)).filter(r => {
    if (r.type !== 'msg' || r.sender !== cx.me || r.redacted) return false
    return !!slotField(serverWire(r).c as Record<string, unknown>)?.startsWith(head)
  })
  const slot = `${head}${cx.clock.now().toString(36)}:${act.aid}`
  await send(cx, room, {
    ch,
    body: typeof act.text === 'string' ? act.text : '',
    auto: { via: doc, slot },
  })
  for (const r of before) await redact(cx, room, r.id)
}

type Moderation = { action: 'unban' | 'let_in' | 'delete_message' | 'timeout'; target: string }

const moderationOf = (rows: unknown, cid: string): Moderation | null => {
  if (!Array.isArray(rows)) return null
  for (const row of rows) {
    if (!Array.isArray(row)) continue
    for (const button of row) {
      if (!isRecord(button) || button.type !== 'button' || button.cid !== cid) continue
      const action = button.action
      const target = button.target
      if (
        button.do === 'moderation' &&
        (action === 'unban' ||
          action === 'let_in' ||
          action === 'delete_message' ||
          action === 'timeout') &&
        typeof target === 'string' &&
        target.length > 0
      )
        return { action, target }
    }
  }
  return null
}

async function moderate(cx: ServerCtx, room: string, action: Moderation): Promise<Pressing> {
  switch (action.action) {
    case 'unban':
      await rolesOps.unban(cx, room, action.target)
      return { kind: 'moderation' }
    case 'let_in':
      await admission.letIn(cx, room, action.target)
      return { kind: 'moderation' }
    case 'delete_message':
      await messagesOps.redact(cx, room, action.target)
      return { kind: 'moderation' }
    case 'timeout':
      await rolesOps.timeout(cx, room, action.target, 600)
      return { kind: 'moderation' }
  }
}

// A gathered slot ends in an effect id, never an action id. Resolve the
// signed alert controls the same way for display and for every press.
async function resolvePost(cx: ServerCtx, room: string, target: string) {
  const t = await cx.db.get('events', target)
  if (!shownPost(t, room)) return null
  const s = cx.sumOf(room)
  const docs = await roomDocs(cx, room)
  const aimed = aimedAt(s, docs, t)
  if (!aimed) return null
  const content = contentOf(t)
  const doc = aimed.doc.doc
  const gathered = !!slotField(content)?.startsWith(doc.id + ':card:')
  const alert =
    Array.isArray(content.components) &&
    content.components.length > 0 &&
    postActions(doc.body).some(
      a => a.kind === 'alert' && a.channel === t.chan && (gathered || a.aid === aimed.aid)
    )
  const slot = gathered && alert ? cardSlot(t) : null
  const active =
    alert && (!gathered || (slot && (await cardHasSingleEntry(cx, t, slot, docs, doc.id))))
  return {
    t,
    aimed,
    gathered,
    docs,
    giveaway: giveawayPost(t, aimed.doc),
    held: heldBy(s, cx.me),
    controls: active ? content.components : undefined,
  }
}

export async function panelOf(cx: ServerCtx, room: string, target: string) {
  const post = await resolvePost(cx, room, target)
  if (!post) return null
  const { aimed, gathered, held, controls } = post
  if (post.giveaway)
    return {
      held,
      components: giveawayButtons,
      giveaway: await giveawayState(cx, post.t, post.giveaway, post.docs),
    }
  return {
    components: controls ?? (gathered ? [] : postComponents(aimed.doc.doc.body, aimed.aid)),
    held,
  }
}

const shownPost = (t: EventRecord | undefined, room: string): t is EventRecord =>
  !!t && t.room === room && t.type === 'msg' && !!t.chan && !t.redacted && !t.purged

// What came of a press on this device.
export type Pressing =
  | { kind: 'roles'; want: Want }
  | { kind: 'run' }
  | { kind: 'moderation' }
  | { kind: 'nothing' }
  | { kind: 'refused' }
  | { kind: 'client' }
  | { kind: 'missing' }

// Presses component `cid` of the runner post `target` as this device's identity: a role press
// carries the want this device's view of its roles gives, a press that runs automations the
// options picked. Nothing is signed for a link or jump, for a press that changes nothing, or for a
// component the post doesn't offer.
export async function press(
  cx: ServerCtx,
  room: string,
  target: string,
  cid: string,
  values: string[] = []
): Promise<Pressing> {
  const post = await resolvePost(cx, room, target)
  if (!post) return { kind: 'missing' }
  const { t, aimed, gathered, held, controls } = post
  if (post.giveaway) {
    await pressGiveaway(cx, t, post.giveaway, post.docs, cid)
    return { kind: 'run' }
  }
  const custom = moderationOf(controls, cid)
  if (custom) return moderate(cx, room, custom)
  if (gathered) return { kind: 'missing' }
  const got = componentPress(aimed.doc.doc.body, aimed.aid, cid, values, held)
  const ch = t.chan as string
  switch (got.pressed.kind) {
    case 'roles': {
      if (got.pressed.change?.refused) return { kind: 'refused' }
      const want = got.want
      if (!want) return { kind: 'nothing' }
      await messagesOps.content(cx, room, 'press', { target, cid, want, ch })
      return { kind: 'roles', want }
    }
    case 'run':
      await messagesOps.content(cx, room, 'press', {
        target,
        cid,
        ...(got.pressed.values?.length ? { values: got.pressed.values } : {}),
        ch,
      })
      return { kind: 'run' }
    case 'client':
      return { kind: 'client' }
    case 'missing':
      return { kind: 'missing' }
  }
}

interface PressState {
  // The (post, component, presser) of each room whose presses this device has to bring roles in
  // line with.
  pending: Map<string, Set<string>>
  cap: ReturnType<typeof opCap> | null
}

const states = new WeakMap<object, PressState>()

const stateOf = (cx: ServerCtx): PressState => {
  let st = states.get(cx)
  if (!st) {
    st = { pending: new Map(), cap: null }
    states.set(cx, st)
  }
  return st
}

const keyOf = (target: string, cid: string, presser: string) => `${target}\n${cid}\n${presser}`

const note = (cx: ServerCtx, room: string, key: string) => {
  const st = stateOf(cx)
  const keys = st.pending.get(room) ?? new Set()
  keys.add(key)
  st.pending.set(room, keys)
}

// Notes the role presses of records just stored, and the role ops that answered a press, whose
// press this device then checks again.
export async function notePresses(cx: ServerCtx, room: string, recs: readonly EventRecord[]) {
  for (const r of recs) {
    if (r.redacted || r.purged) continue
    const c = contentOf(r)
    if (r.type === 'press' && r.layer === 'c') {
      const p = pressOf(c)
      if (p?.want !== undefined) note(cx, room, keyOf(p.target, p.cid, r.sender))
    } else if ((r.type === 'assign' || r.type === 'revoke') && r.layer !== 'c') {
      const cause = pressCauseOf(c)
      const was = cause ? await cx.db.get('events', cause) : undefined
      const p = was && was.room === room ? pressOf(contentOf(was)) : null
      if (was && p?.want !== undefined) note(cx, room, keyOf(p.target, p.cid, was.sender))
    }
  }
}

// The role presses of `presser` on component `cid` of `target`, as the shared rules order them;
// presses this device first saw more than a day ago no longer count.
async function pressesOf(
  cx: ServerCtx,
  room: string,
  target: string,
  cid: string,
  presser: string
): Promise<CausalPress[]> {
  const now = cx.clock.now()
  const recs = await cx.db.getAllFromIndex(
    'events',
    'room_type_sort',
    IDBKeyRange.bound([room, 'press', ''], [room, 'press', '￿'])
  )
  const out: CausalPress[] = []
  for (const r of recs) {
    if (r.layer !== 'c' || r.redacted || r.purged || r.sender !== presser) continue
    if (!pressLive(r.receivedAt, now)) continue
    const p = pressOf(contentOf(r))
    if (!p || p.target !== target || p.cid !== cid || p.want === undefined) continue
    const deps = await orderedDeps(cx, r, ['press'])
    out.push({ id: r.id, deps, want: p.want, at: r.receivedAt })
  }
  return out
}

const standingOf = (s: Summary, ik: string): Standing => ({
  bits: permsOf(s, ik),
  rank: rankOf(s, ik),
})

// Whether the doc's author and this runner may both give `role` to the presser (`give`) or take
// it: each holds Assign roles and outranks the presser and the role, and a role given passes the
// self-service rule with both sides' bits. A runner never gives itself a role.
export const mayPressRole = (
  s: Summary,
  author: string,
  me: string,
  presser: string,
  role: string,
  give: boolean,
  mayGive: boolean
) => {
  const rules = s.rules ?? undefined
  const needs = needsOf(give ? 'add_role' : 'remove_role', s.rules)
  if (needs === null || !s.roles[role] || memberOf(s, presser)?.m !== 'join') return false
  if (give && presser === me) return false
  const a = standingOf(s, author)
  const b = standingOf(s, me)
  if (!mayRun(a, b, needs, { rank: rankOf(s, presser) }, { rank: roleRank(s, role) }, rules))
    return false
  return !give || selfService(s.roles[role].bits ?? 0, mayGive, a.bits & b.bits, rules) === null
}

// The role ops that bring the presser's roles to `want` now.
const changeFor = (
  s: Summary,
  aimed: Aimed,
  cid: string,
  presser: string,
  want: Want
): { add: string[]; remove: string[] } | null => {
  const body = aimed.doc.doc.body
  const held = heldBy(s, presser)
  const shape = componentPress(body, aimed.aid, cid, [], held).pressed
  if (shape.kind !== 'roles' || !shape.panel) return null
  const change = applyWant(want, held, shape.panel, shape.role ?? '', modeOf(body))
  if (change.refused) return null
  return { add: change.add, remove: change.remove }
}

// The turn on the latest press of `presser` on `cid` of `target`.
const pressTurn = (
  cx: ServerCtx,
  room: string,
  aimed: Aimed,
  cid: string,
  presser: string,
  latest: CausalPress
): Turn => {
  const body = aimed.doc.doc.body
  const ops = (s: Summary) => changeFor(s, aimed, cid, presser, latest.want)
  return {
    room,
    event: `press\n${latest.id}`,
    authors: [aimed.doc.author],
    automation: aimed.doc.doc.id,
    locked: lockedDoc(aimed.doc.doc),
    pausable: true,
    moderation: false,
    allowed: s => {
      const c = ops(s)
      return (
        c !== null &&
        [...c.add.map(r => [r, true] as const), ...c.remove.map(r => [r, false] as const)].every(
          ([role, give]) =>
            mayPressRole(s, aimed.doc.author, cx.me, presser, role, give, mayGiveOf(body, role))
        )
      )
    },
    eligible: managesHere,
    done: s => {
      const c = ops(s)
      return c === null || (c.add.length === 0 && c.remove.length === 0)
    },
    act: async () => {
      const c = ops(cx.sumOf(room))
      if (!c) return
      const via = { auto: aimed.doc.doc.id, press: latest.id }
      for (const role of c.remove) await revokeRole(cx, room, presser, role, undefined, via)
      for (const role of c.add) await assignRole(cx, room, presser, role, undefined, via)
    },
  }
}

// Brings each noted presser's roles in line with their latest press, once it has stood for a
// moment, when this device runs automations in `room`. Called on every tick.
export async function pressesDue(cx: ServerCtx, room: string): Promise<Taken[]> {
  const keys = stateOf(cx).pending.get(room)
  if (!keys?.size) return []
  const s = cx.sumOf(room)
  if (s.upgraded || s.rules === null) return []
  if (!runsHere(cx.deps.automations?.() ?? NO_RUNS, room, managesHere(s, cx.me))) return []
  await ready()
  const st = stateOf(cx)
  st.cap ??= opCap()
  const docs = await roomDocs(cx, room)
  const now = cx.clock.now()
  const taken: Promise<Taken>[] = []
  for (const key of [...keys]) {
    const [target, cid, presser] = key.split('\n')
    const presses = await pressesOf(cx, room, target, cid, presser)
    const latestId = latestPressId(presses)
    const latest = presses.find(p => p.id === latestId)
    if (!latest) {
      keys.delete(key)
      continue
    }
    if (!stable(presses, now)) continue
    keys.delete(key)
    const t = await cx.db.get('events', target)
    if (!shownPost(t, room)) continue
    if (!canView(chanFactsOf(s), presser, t.chan as string)) continue
    const aimed = aimedAt(s, docs, t)
    if (!aimed) continue
    const c = changeFor(s, aimed, cid, presser, latest.want)
    if (!c || (c.add.length === 0 && c.remove.length === 0)) continue
    if (!st.cap.take(presser, target, now)) continue
    taken.push(take(cx, pressTurn(cx, room, aimed, cid, presser, latest)))
  }
  return Promise.all(taken)
}
