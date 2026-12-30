import { arr, bool, choice, lit, obj, parseJson, str } from '../schema'
import { defineSetting } from '../settings'
import { LIMITS, parseRule, validFolder, validName } from './program'

export const ORDERS = {
  recent: 'Newest first',
  oldest: 'Oldest first',
  priority: 'Starred first',
  sender: 'Sender',
}
export type Order = keyof typeof ORDERS

export interface Rule {
  id: string
  name: string
  enabled: boolean
  code: string
}

export type Folder = 'inbox' | 'archive' | 'spam' | 'trash' | `folder:${string}`

export interface Mark {
  key: string
  folder: Folder | null
  star: boolean | null
}

export interface Preferences {
  order: Order
  antispam: boolean
  rules: Rule[]
  marks: Mark[]
}

export const defaults = (): Preferences => ({
  order: 'recent',
  antispam: false,
  rules: [],
  marks: [],
})

export const isolatedFolder = (id: Folder | null) => id === 'spam' || id === 'trash'

export const folderName = (id: Folder) => {
  if (id === 'inbox') return 'Inbox'
  if (id === 'archive') return 'Archive'
  if (id === 'spam') return 'Spam'
  if (id === 'trash') return 'Trash'
  // Older rules and saved marks can refer to a custom folder called Trash.
  const name = id.slice(7)
  return name.toLowerCase() === 'trash' ? name + ' (custom)' : name
}

export const validDestination = (id: string): id is Folder =>
  id === 'inbox' ||
  id === 'archive' ||
  id === 'spam' ||
  id === 'trash' ||
  (id.startsWith('folder:') && validFolder(id.slice(7)))

const rule = obj({
  id: str({ min: 1, max: 64 }).refine(s => /^[A-Za-z0-9_-]+$/.test(s), 'a rule ID'),
  name: str({ max: LIMITS.name }).refine(validName, 'a rule name'),
  enabled: bool,
  code: str({ max: LIMITS.script }).refine(s => parseRule(s).ok, 'a valid rule'),
})
const mark = obj({
  key: str({ min: 1, max: 512 }),
  folder: str({ max: LIMITS.folder + 7 })
    .refine(validDestination, 'a folder')
    .nullable(),
  star: bool.nullable(),
})
const saved = obj({
  v: lit(1),
  order: choice('recent', 'oldest', 'priority', 'sender'),
  antispam: bool,
  rules: arr(rule, { max: LIMITS.rules }),
  marks: arr(mark, { max: LIMITS.marks }),
}).refine(
  p =>
    new Set(p.rules.map(r => r.id)).size === p.rules.length &&
    new Set(p.marks.map(m => m.key)).size === p.marks.length,
  'unique rules and marks'
)

// Local preferences have no fields for destinations outside the app, approvals or live jobs.
// Reparse the entire list. Skipping a malformed stop or spam rule could enable a later action.
export const inboxPreferences = defineSetting<Preferences, [string, string]>({
  scope: 'account',
  key: (origin, user) => 'rchat_inbox:' + JSON.stringify([origin, user]),
  decode: raw => {
    if (!raw || raw.length > LIMITS.settings) return defaults()
    const parsed = parseJson(raw, saved)
    if (!parsed.ok) return defaults()
    const { order, antispam, rules, marks } = parsed.value
    return { order, antispam, rules, marks: marks as Mark[] }
  },
  encode: p => {
    const parsed = saved.parse({ ...p, v: 1 })
    if (!parsed.ok) throw new Error('Invalid inbox preferences')
    const raw = JSON.stringify(parsed.value)
    if (raw.length > LIMITS.settings) throw new Error('Inbox preferences are full')
    return raw
  },
})

// Only schema-owned fields enter a live policy. Freezing prevents a retained editor draft or
// a consumer of the published settings from changing a rule behind an existing permission.
export function policy(p: Preferences): Preferences {
  const rules = p.rules.map(({ id, name, enabled, code }) =>
    Object.freeze({ id, name, enabled, code })
  )
  const marks = p.marks.map(({ key, folder, star }) => Object.freeze({ key, folder, star }))
  Object.freeze(rules)
  Object.freeze(marks)
  return Object.freeze({ order: p.order, antispam: p.antispam, rules, marks })
}

export const sameRule = (a: Rule | undefined, b: Rule) =>
  !!a && a.id === b.id && a.name === b.name && a.code === b.code && a.enabled === b.enabled

export const sameRules = (a: Rule[], b: Rule[]) =>
  a.length === b.length && a.every((rule, i) => sameRule(rule, b[i]))

export const samePolicy = (a: Preferences, b: Preferences) =>
  a.order === b.order &&
  a.antispam === b.antispam &&
  sameRules(a.rules, b.rules) &&
  a.marks.length === b.marks.length &&
  a.marks.every((m, i) => {
    const other = b.marks[i]
    return m.key === other.key && m.folder === other.folder && m.star === other.star
  })

export const putRule = (list: Rule[], rule: Rule) =>
  list.some(r => r.id === rule.id) ? list.map(r => (r.id === rule.id ? rule : r)) : [...list, rule]

// One settings update for the entire selection. Refiling an item updates its place in
// the retention order without changing an independent star or folder override.
export function withMark(
  p: Preferences,
  keys: string | readonly string[],
  update: Partial<Omit<Mark, 'key'>>
): Preferences {
  const selected = new Set(typeof keys === 'string' ? [keys] : keys)
  if (selected.size > LIMITS.selection) throw new Error('Too many notifications selected')
  const byKey = new Map(p.marks.map(m => [m.key, m]))
  for (const key of selected) {
    const next = { folder: null, star: null, ...byKey.get(key), ...update, key }
    byKey.delete(key)
    if (next.folder !== null || next.star !== null) byKey.set(key, next)
  }
  return { ...p, marks: [...byKey.values()].slice(-LIMITS.marks) }
}
