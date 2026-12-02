import { type CausalEvent, topoOrder, validateP2p } from '../automation'
import { isRecord } from '../bytes'
import { bytesOf, canonical, utf8 } from './canonical'

// Automation and onboarding docs of a P2P server: content events (`auto`, `onb`, `press`) that
// a client which doesn't know these kinds stores and ignores. Nothing here strikes: a doc or
// press that can't be read is inert.

export const CAPS = {
  automations: 50,
  keywords: 250,
  regexes: 5,
  questions: 10,
  choices: 10,
  rules: 10,
  bytes: 16 * 1024,
} as const

const EVENT_ID_LEN = 32
const ID = /^[A-Za-z0-9_-]{1,64}$/
const CID_MAX = 32
const WANT_MAX = 25

export type Ev = CausalEvent

const smaller = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)

export { topoOrder }

export type OnbPart = 'requirements' | 'rules' | 'questions' | 'welcome'
const PARTS: readonly OnbPart[] = ['requirements', 'rules', 'questions', 'welcome']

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
  const part = PARTS.find(p => p === c.part)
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

// Whether a doc is within the size of one content event.
export const docFits = (c: unknown) => {
  try {
    return utf8(canonical(c)).length <= CAPS.bytes
  } catch {
    return false
  }
}

const listed = (x: unknown, max: number) => x === undefined || (Array.isArray(x) && x.length <= max)

const onbWithin = ({ part, body }: OnbDoc) => {
  const items = body.items
  switch (part) {
    case 'rules':
      return listed(items, CAPS.rules)
    case 'questions':
      return (
        listed(items, CAPS.questions) &&
        ((items ?? []) as unknown[]).every(q => isRecord(q) && listed(q.options, CAPS.choices))
      )
    case 'requirements':
    case 'welcome':
      return true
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

// The docs that apply: per automation id and per onboarding part, the newest valid doc in the
// reader's causal order whose author holds Manage server in the final ACL state. A doc whose
// author lost it, or that the shared rules refuse under the server's `rules`, is passed over and
// the one before applies. An automation is read without the instance's profanity preset, which
// never runs on P2P content.
export const resolveDocs = (
  events: DocEvent[],
  managesServer: (author: string) => boolean,
  rules: number
): Docs => {
  const byId = new Map(events.map(e => [e.id, e]))
  const autos = new Map<string, Held<AutoDoc>>()
  const onboarding = new Map<OnbPart, Held<OnbDoc>>()
  const may = new Map<string, boolean>()
  const manages = (author: string) => {
    const known = may.get(author)
    if (known !== undefined) return known
    const now = managesServer(author)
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
      if (doc.gone) {
        autos.set(doc.id, { ...held, doc })
        continue
      }
      const read = validateP2p(doc.body, rules)
      if ('ok' in read) autos.set(doc.id, { ...held, doc: { ...doc, body: read.ok } })
    } else {
      const doc = parseOnb(e.content)
      if (doc && onbWithin(doc)) onboarding.set(doc.part, { ...held, doc })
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
  // Whose docs these are: each part stops applying when its author loses Manage server.
  savedBy: string[]
}

export const onboardingOf = ({ onboarding }: Docs): P2pOnboarding => ({
  requirements: onboarding.requirements?.doc.body ?? null,
  rules: onboarding.rules?.doc.body ?? null,
  questions: onboarding.questions?.doc.body ?? null,
  welcome: onboarding.welcome?.doc.body ?? null,
  savedBy: [...new Set(PARTS.flatMap(p => onboarding[p]?.author ?? []))].sort(smaller),
})
