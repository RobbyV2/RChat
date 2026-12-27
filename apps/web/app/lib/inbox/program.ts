import { hasInviteCode } from '../p2p/flows'
import { parseJson, str } from '../schema'
import type { InboxKind } from '../types'

export const LIMITS = {
  rules: 32,
  lines: 40,
  script: 4096,
  conditions: 12,
  values: 12,
  value: 100,
  actions: 8,
  name: 60,
  message: 500,
  folder: 40,
  marks: 1000,
  selection: 100,
  settings: 512 * 1024,
  pending: 32,
  recent: 20,
  reviewMs: 15 * 60_000,
  grantMs: 30 * 60_000,
  grantUses: 5,
  grants: 8,
  minute: 6,
} as const

export const FIELDS = {
  kind: 'Notification type',
  source: 'Source',
  place: 'Conversation type',
  sender: 'Sender name',
  peer: 'Specific P2P sender',
  username: 'Hosted username',
  server: 'Server name',
  channel: 'Channel name',
  text: 'Preview contains',
  starts: 'Preview starts with',
  has: 'Includes',
  status: 'Read status',
} as const
export type Field = keyof typeof FIELDS

export const CHOICES = {
  kind: [
    'mention',
    'reply',
    'reaction',
    'here',
    'everyone',
    'role',
    'friend_request',
    'friend_accept',
    'following',
    'event_due',
    'event_started',
    'event_moved',
    'event_cancelled',
  ] satisfies InboxKind[],
  source: ['hosted', 'peer'],
  place: ['channel', 'dm', 'thread', 'friends'],
  has: ['link', 'file', 'emoji', 'role'],
  status: ['unread', 'read'],
} as const

export const ACTIONS = {
  star: 'Star',
  file: 'Move to folder',
  archive: 'Archive',
  spam: 'Move to spam',
  keep: 'Keep in inbox',
  queue: 'Queue one task',
  send: 'Send text in this conversation',
  webhook: 'Call a webhook',
  plugin: 'Run a plugin action',
  stop: 'Skip later rules',
} as const
export type ActionName = keyof typeof ACTIONS
export type JobKind = 'queue' | 'send' | 'webhook' | 'plugin'
export type JobAction = { kind: JobKind; value: string; once?: true }
export type RuleAction = JobAction | { kind: Exclude<ActionName, JobKind>; value: string }

export interface Condition {
  field: Field
  not: boolean
  values: string[]
}

export interface Program {
  match: 'all' | 'any'
  conditions: Condition[]
  actions: RuleAction[]
}

export type ParsedRule =
  { ok: true; program: Program } | { ok: false; line: number; message: string }

export const isJob = (a: RuleAction): a is JobAction =>
  a.kind === 'queue' || a.kind === 'send' || a.kind === 'webhook' || a.kind === 'plugin'

export const withValue = (kind: ActionName) =>
  kind === 'file' || kind === 'queue' || kind === 'send' || kind === 'webhook' || kind === 'plugin'

export const choicesOf = (field: Field): readonly string[] | undefined =>
  Object.hasOwn(CHOICES, field) ? CHOICES[field as keyof typeof CHOICES] : undefined

export const fold = (text: string) =>
  text.normalize('NFKC').toLowerCase().replace(/\s+/gu, ' ').trim()

// Webhook credentials belong only in the ephemeral approval control. A pasted address
// must not survive in a rule, even if it was entered as a condition or a folder name.
const sensitive = (s: string) =>
  hasInviteCode(s) ||
  /:\/\/|(?:^|\s)bearer\s+\S+|\b(?:password|token|secret|api[_-]?key)\s*[=:]\s*\S+/iu.test(fold(s))

const plain = (s: string, max: number) =>
  s.length > 0 &&
  s.length <= max &&
  s.trim() === s &&
  !sensitive(s) &&
  !!fold(s) &&
  !/[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u.test(s)

export const validName = (name: string) => plain(name, LIMITS.name)
export const validFolder = (name: string) =>
  plain(name, LIMITS.folder) &&
  !['all', 'inbox', 'spam', 'archive', 'starred', 'unread', 'reminders'].includes(fold(name))

const alias = /^[a-z][a-z0-9_-]{0,39}$/
export const pluginAction = (text: string) =>
  text.length <= LIMITS.value &&
  /^[a-z][a-z0-9_-]*(?:\.[a-z][a-z0-9_-]*)+$/.test(text) &&
  !text.startsWith('core.')

function actionIssue(kind: ActionName, value: string) {
  if (sensitive(value)) return 'Remove addresses, credentials and invitation codes.'
  if (kind === 'send') {
    if (!plain(value, LIMITS.message)) return 'Enter up to 500 characters on one line.'
    const text = fold(value)
    if (
      /@|^\/|\bwww\.|\$\{|\{\{|\b(?:mailto|javascript|data):|(?:^|[^\p{L}\p{N}])(?:[\p{L}\p{N}-]+\.)+[\p{L}]{2,}\b/iu.test(
        text
      )
    )
      return 'Use plain text without mentions, commands, links or variables.'
  }
  if (kind === 'file' && !validFolder(value))
    return 'Choose a new folder name of up to 40 characters.'
  if (kind === 'queue' && !validName(value)) return 'Enter a task name of up to 60 characters.'
  if (kind === 'webhook' && !alias.test(value))
    return 'Use a lowercase webhook name, such as alerts. Set the URL at review.'
  if (kind === 'plugin' && !pluginAction(value))
    return 'Use a plugin action ID, such as calendar.remind.'
  return null
}

function words(line: string): string[] | null {
  const values: string[] = []
  let at = 0
  while (at < line.length) {
    if (values.length >= LIMITS.values + 2) return null
    const from = at
    if (line[at] === '"') {
      at++
      while (at < line.length && line[at] !== '"') at += line[at] === '\\' ? 2 : 1
      if (line[at++] !== '"') return null
      const read = parseJson(line.slice(from, at), str({ max: LIMITS.message }))
      if (!read.ok) return null
      values.push(read.value)
    } else {
      while (at < line.length && !/\s/u.test(line[at])) at++
      const word = line.slice(from, at)
      if (!/^[a-zA-Z0-9_.-]+$/.test(word)) return null
      values.push(word)
    }
    if (at < line.length && !/\s/u.test(line[at])) return null
    while (at < line.length && /\s/u.test(line[at])) at++
  }
  return values
}

export function parseRule(script: string): ParsedRule {
  const fail = (line: number, message: string): ParsedRule => ({ ok: false, line, message })
  if (script.length > LIMITS.script) return fail(1, 'Use at most 4,096 characters.')
  const lines = script.split(/\r?\n/)
  if (lines.length > LIMITS.lines) return fail(LIMITS.lines + 1, 'Use at most 40 lines.')
  let match: Program['match'] | undefined
  const conditions: Condition[] = []
  const actions: RuleAction[] = []
  let then = false
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim()
    const n = i + 1
    if (!line) continue
    if (!match) {
      if (line !== 'all' && line !== 'any') return fail(n, 'Start with all or any.')
      match = line
      continue
    }
    if (!then && line === 'then') {
      if (!conditions.length) return fail(n, 'Add a condition before then.')
      then = true
      continue
    }
    const tokens = words(line)
    if (!tokens) return fail(n, 'Check double quotes and spaces. Use up to 12 values.')
    if (!then) {
      if (conditions.length >= LIMITS.conditions) return fail(n, 'Use up to 12 conditions.')
      const not = tokens[0] === 'not'
      const [field, ...values] = tokens.slice(not ? 1 : 0)
      if (!field || !Object.hasOwn(FIELDS, field))
        return fail(n, 'Choose a condition or write then.')
      const f = field as Field
      const choices = choicesOf(f)
      if (f === 'peer' && values.some(v => !/^[a-f0-9]{64}$/.test(v)))
        return fail(n, 'Choose a P2P sender in the list editor.')
      if (values.some(sensitive))
        return fail(n, 'Use a plain phrase or domain without credentials or an address.')
      if (
        !values.length ||
        values.length > LIMITS.values ||
        values.some(v => !plain(v, LIMITS.value))
      )
        return fail(n, 'Enter 1 to 12 values of up to 100 characters each.')
      if (choices && values.some(v => !choices.includes(v)))
        return fail(n, 'Choose from ' + choices.join(', ') + '.')
      conditions.push({ field: f, not, values })
    } else {
      if (actions.length >= LIMITS.actions) return fail(n, 'Use up to 8 actions.')
      const once = tokens[0] === 'once'
      const parts = once ? tokens.slice(1) : tokens
      const [name, value = ''] = parts
      if (!Object.hasOwn(ACTIONS, name)) return fail(n, 'Choose an action from the list.')
      const kind = name as ActionName
      if (once && kind !== 'send' && kind !== 'plugin' && kind !== 'webhook')
        return fail(n, 'Use once with send, plugin or webhook.')
      if (parts.length !== (withValue(kind) ? 2 : 1))
        return fail(
          n,
          withValue(kind)
            ? 'Add one value. Put phrases in double quotes.'
            : 'Remove the extra value.'
        )
      const issue = actionIssue(kind, value)
      if (issue) return fail(n, issue)
      if (actions.some(a => a.kind === kind && a.value === value))
        return fail(n, 'Remove the duplicate action.')
      if (actions.some(a => a.kind === 'stop')) return fail(n, 'Put stop on the last line.')
      if (once && (kind === 'send' || kind === 'plugin' || kind === 'webhook'))
        actions.push({ kind, value, once: true })
      else actions.push({ kind, value })
    }
  }
  if (!then || !actions.length) return fail(lines.length, 'Add then and at least one action.')
  return { ok: true, program: { match: match!, conditions, actions } }
}

const quoted = (v: string) => (/^[a-zA-Z0-9_.-]+$/.test(v) ? v : JSON.stringify(v))

export const writeRule = (program: Program) =>
  [
    program.match,
    ...program.conditions.map(c =>
      [c.not ? 'not ' + c.field : c.field, ...c.values.map(quoted)].join(' ')
    ),
    'then',
    ...program.actions.map(a =>
      [
        ...(isJob(a) && a.once ? ['once'] : []),
        a.kind,
        ...(withValue(a.kind) ? [quoted(a.value)] : []),
      ].join(' ')
    ),
  ].join('\n')

export const newRule = (): Program => ({
  match: 'all',
  conditions: [{ not: false, field: 'kind', values: ['mention', 'reply'] }],
  actions: [{ kind: 'star', value: '' }],
})

export const exampleRule = `all
kind mention reply
text "release" "deploy"
not has link
then
star
file "Releases"
queue "Check release"
stop`
