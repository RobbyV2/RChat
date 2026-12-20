import { colorHex } from './hex_color'
import type { Message, UserRef } from './types'
import type { Delivery, OutgoingWebhook } from './api/gen'
export type {
  Delivery,
  OutgoingList,
  OutgoingSecret,
  OutgoingWebhook,
  Webhook,
  WebhookSecret,
} from './api/gen'

// Author keys of incoming webhooks start with `@`, which usernames cannot contain.
const PREFIX = '@webhook:'

export const isWebhookAuthor = (username: string | null | undefined) =>
  typeof username === 'string' && username.startsWith(PREFIX)

export const webhookIdOf = (username: string): number | null => {
  if (!isWebhookAuthor(username)) return null
  const id = Number(username.slice(PREFIX.length))
  return Number.isSafeInteger(id) && id > 0 ? id : null
}

// Posts of a server's automations carry `@auto:<id>`, another key no username can take.
const AUTO = '@auto:'

export const isAutomationAuthor = (username: string | null | undefined) =>
  typeof username === 'string' && username.startsWith(AUTO)

export const automationIdOf = (username: string): string | null => {
  if (!isAutomationAuthor(username)) return null
  const id = username.slice(AUTO.length)
  return /^[1-9][0-9]*$/.test(id) && Number.isSafeInteger(Number(id)) ? id : null
}

// An author who posts under a key rather than as an account: a webhook or an automation.
export const isKeyedAuthor = (username: string | null | undefined) =>
  isWebhookAuthor(username) || isAutomationAuthor(username)

// A message that keeps the name and picture it was posted with.
export const isWebhookMessage = (m: Pick<Message, 'author' | 'webhook'>) =>
  !!m.webhook || isKeyedAuthor(m.author.username)

export const OUTGOING_EVENTS: { key: string; label: string }[] = [
  { key: 'message.created', label: 'Message sent' },
  { key: 'message.updated', label: 'Message edited' },
  { key: 'message.deleted', label: 'Message deleted' },
  { key: 'member.joined', label: 'Member joined' },
  { key: 'member.left', label: 'Member left' },
  { key: 'reaction.added', label: 'Reaction added' },
  { key: 'reaction.removed', label: 'Reaction removed' },
  { key: 'poll.ended', label: 'Poll ended' },
  { key: 'automation.action', label: 'Automation action' },
]

export const eventLabel = (key: string) =>
  OUTGOING_EVENTS.find(e => e.key === key)?.label ?? (key === 'ping' ? 'Test' : key)

export const WEBHOOK_NAME_MAX = 80
export const OUTGOING_MAX = 10

// The full URL to post to, from the path the server returns once.
export const webhookUrl = (origin: string, path: string) => `${origin.replace(/\/+$/, '')}${path}`

// A local check of a webhook name, before the server applies its own (it also refuses names
// of people in the server).
export function nameProblem(name: string): string | null {
  const t = name.trim()
  if (!t) return 'Name is required'
  if ([...t].length > WEBHOOK_NAME_MAX) return `Name must be at most ${WEBHOOK_NAME_MAX} characters`
  if (/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(t)) return 'Name has invalid characters'
  if (t.normalize('NFKC').replace(/\s+/g, ' ').toLowerCase() === 'instance staff')
    return 'Pick another name'
  return null
}

// Changes to someone else's webhook that set what it receives or can do make you its owner.
export const takesOver = (owner: UserRef | null, me: string | null | undefined) =>
  !owner || !me || owner.username.toLowerCase() !== me.toLowerCase()

export const OWNER_NOTE = 'You will become the owner of this webhook.'

export const TAKEOVER_URL = 'Enter the destination URL to take over this webhook.'

// Taking a webhook over never shows the previous owner's URL: the new owner types the whole URL.
export const takeoverUrlProblem = (raw: string): string | null =>
  raw.trim() ? urlProblem(raw) : TAKEOVER_URL

type OutgoingBefore = Pick<OutgoingWebhook, 'url' | 'events'> & { url_hidden?: boolean }

// The URL an outgoing edit sends: none when only the owner sees it and the field stays empty.
export function outgoingUrl(before: OutgoingBefore, url: string): string | undefined {
  const t = url.trim()
  return before.url_hidden && !t ? undefined : t
}

// Whether an outgoing edit changes what it receives: its URL or its events.
export function outgoingReach(
  before: OutgoingBefore,
  after: { url: string; events: string[] }
): boolean {
  const same = (a: string[], b: string[]) =>
    a.length === b.length && [...a].sort().join(' ') === [...b].sort().join(' ')
  const url = outgoingUrl(before, after.url)
  return (url !== undefined && url !== before.url) || !same(before.events, after.events)
}

// A local check of an outgoing URL; the server also checks the address it resolves to.
export function urlProblem(raw: string): string | null {
  const t = raw.trim()
  if (!t) return 'URL is required'
  let url: URL
  try {
    url = new URL(t)
  } catch {
    return 'Enter a full URL, like https://example.com/hook'
  }
  if (url.protocol !== 'https:' && url.protocol !== 'http:') return 'URL must use https'
  if (url.username || url.password) return 'URL must not contain credentials'
  if (url.hash) return 'URL must not contain a fragment'
  return null
}

export const embedColor = colorHex

// Only http(s) links are ever rendered as links.
export const safeLink = (url: string | null | undefined): string | null => {
  if (!url) return null
  try {
    const u = new URL(url)
    return u.protocol === 'http:' || u.protocol === 'https:' ? u.toString() : null
  } catch {
    return null
  }
}

// Inline fields sit side by side, up to three per row; others take a full row.
export function fieldRows<T extends { inline?: boolean }>(fields: T[]): T[][] {
  const rows: T[][] = []
  for (const f of fields) {
    const last = rows[rows.length - 1]
    if (f.inline && last && last.length < 3 && last.every(x => x.inline)) last.push(f)
    else rows.push([f])
  }
  return rows
}

export const deliveryText = (d: Delivery): string => {
  const code = d.last_code !== null ? `HTTP ${d.last_code}` : null
  const time = d.last_ms !== null ? `${d.last_ms} ms` : null
  const parts = [code, time].filter((x): x is string => x !== null)
  if (d.status === 'delivered') return parts.join(', ') || 'Delivered'
  if (d.status === 'pending')
    return d.attempts === 0
      ? 'Waiting'
      : `Retrying (${d.attempts} tries)${d.last_error ? `: ${d.last_error}` : ''}`
  return `Failed after ${d.attempts} ${d.attempts === 1 ? 'try' : 'tries'}${d.last_error ? `: ${d.last_error}` : ''}`
}
