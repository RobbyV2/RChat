import { useEffect, useState } from 'react'
import { plural } from './bytes'
import { ask, ops, sendTo } from './asks'
import type { AccountSession } from './client/session'
import type { ConfirmRequest } from './store_types'
import { expiryText } from './rules'
import type { JoinedVia, PasswordStatus, ServerPassword, ServerPasswords } from './types'
import { time } from './platform/time'
import { fitting, jsonOr, lit, obj, str } from './schema'

export const EXPIRY_PRESETS: { label: string; seconds: number }[] = [
  { label: '30 minutes', seconds: 30 * 60 },
  { label: '1 hour', seconds: 3600 },
  { label: '6 hours', seconds: 6 * 3600 },
  { label: '12 hours', seconds: 12 * 3600 },
  { label: '1 day', seconds: 86400 },
  { label: '7 days', seconds: 7 * 86400 },
  { label: '30 days', seconds: 30 * 86400 },
]

export const USE_PRESETS = [1, 2, 5, 10, 25, 100]

const USES_MAX = 10_000
const EXPIRY_MIN = 60
export const EXPIRY_MAX = 365 * 86400
export const ACTIVE_MAX = 50
const SECRET_MIN = 8
export const SHORT_PASSWORD = 'Use at least 8 characters'

export const passwordName = (label: string | null, id: number) =>
  `${label ?? 'Untitled password'} #${id}`

export const joinedWithText = (via: JoinedVia) => {
  if (via.kind === 'instance') return 'Added by the instance'
  const label =
    via.kind === 'permanent'
      ? 'Server password'
      : via.kind === 'removed'
        ? 'Removed password'
        : via.label
  return `Joined with ${passwordName(label, via.id)}`
}

// Ask before reviving an ended password. The second write is bound to the exact row
// the server identified. Cancellation leaves the form and the previous password intact.
export async function confirmReuse<T>(
  askConfirm: (request: ConfirmRequest) => void,
  write: (reuseId: number) => Promise<T>
): Promise<T | null> {
  try {
    return await write(0)
  } catch (error) {
    const message = error instanceof Error ? error.message : ''
    const match = /^This password was used here before \(#(\d+)\)\. Use it again\?$/.exec(message)
    if (!match) throw error
    const accepted = await new Promise<boolean>(resolve =>
      askConfirm({
        title: 'Reuse password',
        body: message,
        confirm: 'Use it again',
        action: () => resolve(true),
        onCancel: () => resolve(false),
      })
    )
    return accepted ? write(Number(match[1])) : null
  }
}

// Read the bounded listing window before counting live passwords or pruning local
// secrets. A revived password can have an id below the first page.
export async function passwordWindow(
  account: AccountSession,
  server: string,
  signal?: AbortSignal
) {
  const path = { name: server }
  const first = await sendTo(account, ask.call(ops.list_passwords, { path, signal }))
  const passwords = [...first.passwords]
  let before = first.next
  while (before && !signal?.aborted) {
    const page = await sendTo(
      account,
      ask.call(ops.list_passwords, { path, query: { before }, signal })
    )
    passwords.push(...page.passwords)
    if (!page.next || page.next >= before) break
    before = page.next
  }
  return { ...first, passwords, next: null }
}

export const tooShort = (password: string) => {
  const trimmed = password.trim()
  return trimmed !== '' && Array.from(trimmed).length < SECRET_MIN
}

export const STATUS_LABEL: Record<PasswordStatus, string> = {
  live: 'Live',
  expired: 'Expired',
  used_up: 'Used up',
  revoked: 'Revoked',
}

export const statusAt = (p: ServerPassword, now: number): PasswordStatus =>
  p.status === 'live' && p.expires_at !== null && p.expires_at <= now ? 'expired' : p.status

export const isClosed = (s: ServerPasswords, now: number) =>
  s.protected && !s.permanent && !s.passwords.some(p => statusAt(p, now) === 'live')

export const usesText = (uses: number, max: number | null) =>
  max === null ? plural(uses, 'use') : `${uses}/${max}`

export const usesLeftText = (left: number) => `${plural(Math.max(0, left), 'use')} left`

export const countdown = (expiresAt: number, now: number) => expiryText(expiresAt - now)

export const absoluteTime = (seconds: number) =>
  new Date(seconds * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })

export const tickMs = (remaining: number) => (remaining <= 120 ? 1000 : 30_000)

export const parseUses = (raw: string): number | null => {
  const text = raw.trim()
  if (!/^\d+$/.test(text)) return null
  const n = Number(text)
  return n >= 1 && n <= USES_MAX ? n : null
}

const pad = (n: number) => String(n).padStart(2, '0')

export const toLocalInput = (ms: number) => {
  const d = new Date(ms)
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`
}

export const customExpiry = (
  local: string,
  nowMs: number
): { at: number; error: null } | { at: null; error: string } => {
  const ms = local ? new Date(local).getTime() : NaN
  if (!Number.isFinite(ms)) return { at: null, error: 'Pick a date and time' }
  const at = Math.floor(ms / 1000)
  const now = Math.floor(nowMs / 1000)
  if (at - now < EXPIRY_MIN) return { at: null, error: 'Pick a time at least a minute away' }
  if (at - now > EXPIRY_MAX) return { at: null, error: 'Pick a time within a year' }
  return { at, error: null }
}

export interface SecretBook {
  v: 1
  servers: Record<string, Record<string, string>>
}

export const emptySecrets = (): SecretBook => ({ v: 1, servers: {} })

export const secretsKey = (username: string) => `rchat_server_passwords:${username}`

const secretBook = obj({ v: lit(1), servers: fitting(fitting(str({ min: 1 }))) })

export const parseSecrets = (raw: string | null): SecretBook => {
  const read = jsonOr(raw, secretBook, null)
  if (!read) return emptySecrets()
  const servers: SecretBook['servers'] = {}
  for (const [server, ids] of Object.entries(read.servers)) {
    const kept = Object.fromEntries(Object.entries(ids).filter(([id]) => /^\d+$/.test(id)))
    if (Object.keys(kept).length) servers[server] = kept
  }
  return { v: 1, servers }
}

export const withSecret = (
  book: SecretBook,
  server: string,
  id: number,
  secret: string
): SecretBook => ({
  v: 1,
  servers: { ...book.servers, [server]: { ...book.servers[server], [String(id)]: secret } },
})

export const keepSecrets = (book: SecretBook, server: string, live: number[]): SecretBook => {
  const ids = book.servers[server]
  if (!ids) return book
  const kept = Object.fromEntries(Object.entries(ids).filter(([id]) => live.includes(Number(id))))
  const servers = { ...book.servers }
  if (Object.keys(kept).length) servers[server] = kept
  else delete servers[server]
  return { v: 1, servers }
}

export const secretFor = (book: SecretBook, server: string, id: number) =>
  book.servers[server]?.[String(id)] ?? null

const nowSeconds = () => Math.floor(time().now() / 1000)

export function useNow(ms: number) {
  const [now, setNow] = useState(nowSeconds)
  useEffect(() => {
    setNow(nowSeconds())
    const id = time().every(ms, () => setNow(nowSeconds()))
    return () => id()
  }, [ms])
  return now
}
