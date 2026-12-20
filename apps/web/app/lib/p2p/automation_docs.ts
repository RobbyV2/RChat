import {
  type CausalEvent,
  ONB_PARTS,
  type OnbPart,
  onboardingPart,
  topoOrder,
  validateP2p,
} from '../automation'
import { isRecord } from '../bytes'
import { bytesOf, canonical, utf8 } from './canonical'
import { LOCAL } from './limits'

// Automation and onboarding docs of a P2P server: content events (`auto`, `onb`, `press`) that
// a client which doesn't know these kinds stores and ignores. Nothing here strikes: a doc or
// press that can't be read is inert.

export const CAPS = {
  automations: LOCAL.automation.perRoom,
  keywords: LOCAL.automation.keywords,
  regexes: LOCAL.automation.regexes,
  bytes: 16 * 1024,
} as const

const EVENT_ID_LEN = 32
const ID = /^[A-Za-z0-9_-]{1,64}$/
const CID_MAX = 32
const WANT_MAX = 25

export type Ev = CausalEvent

const smaller = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)

export { topoOrder }

export type { OnbPart }

export interface AutoDoc {
  id: string
  v: 1
  // The automation, in the shape the shared rules read. Empty when `gone`.
  body: Record<string, unknown>
  gone: boolean
}

export interface OnbDoc {
  part: OnbPart
  v: 1
  body: Record<string, unknown>
}

export type Want = 'on' | 'off' | string[]

export interface PressDoc {
  target: string
  cid: string
  want: Want
}

const typed = (x: unknown) => isRecord(x) && typeof x.type === 'string'

const bodyOk = (b: unknown): b is Record<string, unknown> =>
  isRecord(b) &&
  (b.name === undefined || typeof b.name === 'string') &&
  typed(b.trigger) &&
  Array.isArray(b.actions) &&
  b.actions.every(typed) &&
  (b.conditions === undefined || (Array.isArray(b.conditions) && b.conditions.every(typed)))

export const parseAuto = (c: unknown): AutoDoc | null => {
  if (!isRecord(c) || c.v !== 1 || typeof c.id !== 'string' || !ID.test(c.id)) return null
  if (c.gone !== undefined && typeof c.gone !== 'boolean') return null
  if (c.gone) return { id: c.id, v: 1, body: {}, gone: true }
  return bodyOk(c.body) ? { id: c.id, v: 1, body: c.body, gone: false } : null
}

export const parseOnb = (c: unknown): OnbDoc | null => {
  if (!isRecord(c) || c.v !== 1 || !isRecord(c.body)) return null
  const part = ONB_PARTS.find(p => p === c.part)
  return part ? { part, v: 1, body: c.body } : null
}

const wantOk = (w: unknown): w is Want =>
  w === 'on' ||
  w === 'off' ||
  (Array.isArray(w) &&
    w.length <= WANT_MAX &&
    w.every(r => typeof r === 'string' && r.length > 0) &&
    new Set(w).size === w.length)

export const parsePress = (c: unknown): PressDoc | null =>
  isRecord(c) &&
  bytesOf(c.target, EVENT_ID_LEN) !== null &&
  typeof c.target === 'string' &&
  typeof c.cid === 'string' &&
  c.cid.length > 0 &&
  c.cid.length <= CID_MAX &&
  wantOk(c.want)
    ? { target: c.target, cid: c.cid, want: c.want }
    : null

// Whether a room's automations are paused, from its `auto_state` register: a malformed one reads
// as not paused.
export const autoPaused = (state: unknown) => isRecord(state) && state.paused === true

// Whether a room gives back roles when people rejoin, from its `auto_state` register: a malformed
// one reads as off.
export const autoMemory = (state: unknown) => isRecord(state) && state.memory === true

// The `auto_state` register's content with `patch`, keeping the fields it does not change.
export const autoStateContent = (
  current: Record<string, unknown> | null,
  patch: { paused: boolean } | { memory: boolean }
): Record<string, unknown> => ({ ...(current ?? {}), ...patch })

// Whether a doc is within the size of one content event.
export const docFits = (c: unknown) => {
  try {
    return utf8(canonical(c)).length <= CAPS.bytes
  } catch {
    return false
  }
}

export interface DocEvent extends Ev {
  author: string
  kind: string
  content: unknown
  // Where it was posted.
  channel?: string
}

export interface Held<T> {
  doc: T
  event: string
  author: string
  channel?: string
}

export interface Docs {
  // By id, at most 50.
  autos: Held<AutoDoc>[]
  onboarding: Partial<Record<OnbPart, Held<OnbDoc>>>
}

// Whether an automation may be changed only by the room's owners (`options.locked`).
export const safetyRule = (body: Record<string, unknown>) =>
  isRecord(body.trigger) && body.trigger.type === 'staff_action_rate'

export const lockedDoc = (doc: AutoDoc) =>
  !doc.gone && isRecord(doc.body.options) && doc.body.options.locked === true

// Apply the same quota when authoring and resolving docs. References inside nested any/not
// conditions count once each, alongside writes and threshold triggers.
export const withinCounterLimit = (bodies: Record<string, unknown>[]) => {
  const names = new Set<string>()
  const visit = (node: unknown) => {
    if (!isRecord(node)) return
    if (node.type === 'counter_reached' && typeof node.counter === 'string') names.add(node.counter)
    if (
      (node.type === 'counter' || node.type === 'counter_add' || node.type === 'counter_set') &&
      typeof node.name === 'string'
    )
      names.add(node.name)
    if (node.type === 'not') visit(node.of)
    if (node.type === 'any' && Array.isArray(node.of)) node.of.forEach(visit)
  }
  for (const body of bodies) {
    visit(body.trigger)
    if (Array.isArray(body.conditions)) body.conditions.forEach(visit)
    if (Array.isArray(body.actions)) body.actions.forEach(visit)
  }
  return names.size <= 10
}

// The docs that apply: per automation id and per onboarding part, the newest valid doc in the
// reader's causal order whose author may manage automations in the final ACL state. A doc
// whose author lost it, or that the shared rules refuse under the server's `rules`, is passed
// over and the one before applies. A locked automation counts only from an owner (`owns`), and
// only an owner's doc replaces or removes one. An automation is read without the instance's
// profanity preset, which never runs on P2P content; an onboarding part is read with the P2P
// limits.
export const resolveDocs = (
  events: DocEvent[],
  managesAutomations: (author: string) => boolean,
  owns: (author: string) => boolean,
  rules: number
): Docs => {
  const byId = new Map(events.map(e => [e.id, e]))
  const autos = new Map<string, Held<AutoDoc>>()
  const onboarding = new Map<OnbPart, Held<OnbDoc>>()
  const may = new Map<string, boolean>()
  const manages = (author: string) => {
    const known = may.get(author)
    if (known !== undefined) return known
    const now = managesAutomations(author)
    may.set(author, now)
    return now
  }
  for (const id of topoOrder(events)) {
    const e = byId.get(id)
    if (!e || (e.kind !== 'auto' && e.kind !== 'onb') || !manages(e.author)) continue
    const held = { event: e.id, author: e.author, ...(e.channel ? { channel: e.channel } : {}) }
    if (e.kind === 'auto') {
      const doc = parseAuto(e.content)
      if (!doc) continue
      const was = autos.get(doc.id)
      if (was && (lockedDoc(was.doc) || safetyRule(was.doc.body)) && !owns(e.author)) continue
      if (doc.gone) {
        autos.set(doc.id, { ...held, doc })
        continue
      }
      if (safetyRule(doc.body) && !owns(e.author)) continue
      const read = validateP2p(doc.body, rules)
      if (!('ok' in read)) continue
      const next = { ...doc, body: read.ok }
      if (lockedDoc(next) && !owns(e.author)) continue
      const others = [...autos.values()].filter(h => h.doc.id !== doc.id && !h.doc.gone)
      if (!withinCounterLimit([...others.map(h => h.doc.body), next.body])) continue
      autos.set(doc.id, { ...held, doc: next })
    } else {
      const doc = parseOnb(e.content)
      const read = doc && onboardingPart(doc.part, doc.body)
      if (doc && read && 'ok' in read)
        onboarding.set(doc.part, { ...held, doc: { ...doc, body: read.ok } })
    }
  }
  return {
    autos: [...autos.values()]
      .filter(a => !a.doc.gone)
      .sort((a, b) => smaller(a.doc.id, b.doc.id))
      .slice(0, CAPS.automations),
    onboarding: Object.fromEntries(onboarding),
  }
}

export interface P2pOnboarding {
  requirements: Record<string, unknown> | null
  rules: Record<string, unknown> | null
  questions: Record<string, unknown> | null
  welcome: Record<string, unknown> | null
  // Whose docs these are: each part stops applying when its author loses the right to manage
  // automations.
  savedBy: string[]
}

export const onboardingOf = ({ onboarding }: Docs): P2pOnboarding => ({
  requirements: onboarding.requirements?.doc.body ?? null,
  rules: onboarding.rules?.doc.body ?? null,
  questions: onboarding.questions?.doc.body ?? null,
  welcome: onboarding.welcome?.doc.body ?? null,
  savedBy: [...new Set(ONB_PARTS.flatMap(p => onboarding[p]?.author ?? []))].sort(smaller),
})
