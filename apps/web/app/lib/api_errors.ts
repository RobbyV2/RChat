import { featureItem } from './features/switches'
import { ADMIN_ROWS, BRAND_ROWS } from './admin/rows.gen'
import { ApiError } from './api'
import type { ApiErrorBody, Problem, ReasonKind } from './api/gen'
import { Refused } from './refusal'
import { cause, label, logWarn } from './log'
import { blockedText } from './guard_text'

// Why a request was refused, as the app reasons about it: the server's kind (or the kind a P2P
// room or an app gave), or `denied`, an answer with no reason (the caller cannot open the thing,
// or it is not there), `offline`, a request that never got an answer, or `unknown`.
export type RefusalKind = ReasonKind | 'denied' | 'offline' | 'unknown'

export interface Refusal {
  kind: RefusalKind
  // The server's own line, in plain text.
  message: string
  // The switch, limit or permission the refusal is about.
  control: string | null
  // The fields of the request the refusal is about.
  fields: readonly string[]
  // Seconds to wait before asking again.
  retryAfter: number | null
  // The channel a `confirm` refusal opens.
  channel: number | null
  // Each value that is wrong in a config the request carried.
  problems: readonly Problem[]
  // What the refusal points at in the request, such as the slowest of patterns too slow to run.
  detail: string | null
  status: number | null
  // The message of the server rule that blocked it, as the server's managers wrote it.
  ruleMessage: string | null
}

const seconds = (v: unknown): number | null =>
  typeof v === 'number' && Number.isFinite(v) && v > 0 ? Math.ceil(v) : null

const byStatus = (status: number): RefusalKind => {
  if (status === 401) return 'sign_in'
  if (status === 403 || status === 404) return 'denied'
  if (status === 409) return 'conflict'
  if (status === 429) return 'rate'
  if (status === 400 || status === 422) return 'invalid'
  if (status >= 500) return 'unavailable'
  return 'unknown'
}

// A refusal body as the app reasons about it. A body without a reason is a denial when the
// status says so.
const fromBody = (
  body: ApiErrorBody | null,
  message: string,
  status: number | null,
  retryAfter: number | null
): Refusal => {
  const why = body?.reason ?? null
  return {
    kind: why?.kind ?? (status === null ? 'unknown' : byStatus(status)),
    message,
    control: why?.control ?? null,
    fields: why?.field ? [why.field] : [],
    retryAfter: seconds(why?.retry_after) ?? seconds(retryAfter),
    channel: why?.channel ?? null,
    problems: why?.problems ?? [],
    detail: why?.detail ?? null,
    status,
    ruleMessage: body?.rule_message ?? null,
  }
}

const plain = (kind: RefusalKind, message: string): Refusal => ({
  kind,
  message,
  control: null,
  fields: [],
  retryAfter: null,
  channel: null,
  problems: [],
  detail: null,
  status: null,
  ruleMessage: null,
})

// Any failure of a request as a refusal. This is the one place that reads the shape errors come
// in: the API client's error and the body the server sent with it, a request that was cut off
// or timed out, and anything else thrown on the way.
export const refusalOf = (error: unknown): Refusal => {
  if (error instanceof ApiError)
    return fromBody(error.refusal, error.message, error.status, error.retryAfter)
  if (error instanceof Refused) return fromBody(error.refusal, error.message, null, null)
  if (error instanceof Error) {
    if (error.name === 'TimeoutError') return plain('unavailable', 'The request took too long')
    if (error.name === 'AbortError') return plain('unknown', 'The request was stopped')
    if (error instanceof TypeError) return plain('offline', 'No answer from the server')
    return plain('unknown', error.message || 'Something went wrong')
  }
  return plain('unknown', typeof error === 'string' && error ? error : 'Something went wrong')
}

// `error` with `line` in place of the server's line, the rest of the refusal as it was.
export const reworded = (error: unknown, line: string): unknown =>
  error instanceof ApiError
    ? new ApiError(line, error.status, error.data, error.retryAfter)
    : error instanceof Refused
      ? new Refused({ ...error.refusal, error: line })
      : error

// A failure as it crosses to a worker or another tab: a refusal keeps its message, status and
// body, and `refusedAgain` makes the same refusal of them on the other side.
export const crossing = (error: unknown): { error: string; status?: number; data?: unknown } =>
  error instanceof ApiError
    ? { error: error.message, status: error.status, data: error.data }
    : { error: error instanceof Error ? error.message : String(error) }

export const refusedAgain = (message: string, status: number, data: unknown): Error =>
  new ApiError(message, status, data)

// The status the server answered with; null for a request that got no answer.
// Only the sign-in form needs the short-lived challenge. Keep it out of general error views.
export const secondFactorOf = (error: unknown) =>
  error instanceof ApiError ? (error.refusal?.second_factor ?? null) : null

export const statusOf = (error: unknown): number | null => refusalOf(error).status

// Whether the answer was that the thing is not there (or not the caller's to see).
export const missing = (error: unknown): boolean => refusalOf(error).status === 404

// `fallback` in place of a thing that is not there; any other failure stays a failure.
export const orMissing =
  <F>(fallback: F) =>
  (error: unknown): F => {
    if (missing(error)) return fallback
    throw error
  }

// Whether asking again can help without the person changing anything.
export const canRetry = (r: Refusal): boolean =>
  r.kind === 'rate' ||
  r.kind === 'capacity' ||
  r.kind === 'unavailable' ||
  r.kind === 'offline' ||
  r.kind === 'unknown'

// Where a refusal is shown: under the field it is about, as a notice with a way to ask again, on
// the control that is turned off, as the connection state, as a prompt to log in again, or
// inside the app that refused (in its own words).
export type RefusalPlace = 'field' | 'notice' | 'control' | 'connection' | 'sign_in' | 'app'

export interface RefusalView {
  where: RefusalPlace
  // What the person reads. Never a code.
  line: string
  // Whether asking again can help, and the seconds to wait first.
  retry: boolean
  wait: number | null
  fields: readonly string[]
}

// A wait as people say it: seconds under a minute, then whole minutes.
export const waitText = (seconds: number): string => {
  if (seconds < 60) return seconds === 1 ? '1 second' : `${seconds} seconds`
  const minutes = Math.round(seconds / 60)
  return minutes === 1 ? 'about a minute' : `about ${minutes} minutes`
}

// What a control is called in a line: its admin page row's label, else its words, the first one
// capitalized.
export const controlLabel = (control: string | null): string | null => {
  const row = [...ADMIN_ROWS, ...BRAND_ROWS].find(r => r.key === control)
  if (row) return row.label
  const words = (control ?? '').replace(/[._-]+/g, ' ').trim()
  return words ? words[0].toUpperCase() + words.slice(1) : null
}

const again = (wait: number | null) =>
  wait === null ? 'Try again in a moment.' : `Try again in ${waitText(wait)}.`

const OFF: Record<'off_site' | 'off_account' | 'off_server' | 'off_channel' | 'off_app', string> = {
  off_site: 'on this site',
  off_account: 'for your account',
  off_server: 'in this server',
  off_channel: 'in this channel',
  off_app: 'for this app',
}

// What to show for a refusal, and where.
export const refusalView = (r: Refusal): RefusalView => {
  const base = { retry: canRetry(r), wait: r.retryAfter, fields: r.fields }
  const thing = controlLabel(r.control)
  switch (r.kind) {
    case 'invalid':
      return { ...base, where: r.fields.length ? 'field' : 'notice', line: r.message }
    case 'rate':
      return {
        ...base,
        where: 'notice',
        line: `You are doing that too fast. ${again(r.retryAfter)}`,
      }
    case 'capacity':
      return {
        ...base,
        where: 'notice',
        line: `This site is at capacity${thing ? ` for ${thing.toLowerCase()}` : ''} right now. ${again(r.retryAfter)}`,
      }
    case 'unavailable':
      return {
        ...base,
        where: 'notice',
        line: `The server cannot do that right now. ${again(r.retryAfter)}`,
      }
    case 'off_site':
    case 'off_account':
    case 'off_server':
    case 'off_channel':
    case 'off_app':
      return {
        ...base,
        where: 'control',
        line: featureItem(r.control ?? '')
          ? `${r.message.replace(/\.$/, '')}.`
          : `${thing ?? 'This'} is turned off ${OFF[r.kind]}.`,
      }
    case 'perm':
      return { ...base, where: 'control', line: 'You do not have permission to do that here.' }
    case 'forced':
    case 'service':
    case 'encryption':
      return { ...base, where: 'control', line: r.message }
    case 'trust_required':
      return { ...base, where: 'notice', line: "This device's check did not finish. Try again." }
    case 'locked':
    case 'limit':
    case 'conflict':
    case 'confirm':
    case 'keys':
    case 'ended':
      return { ...base, where: 'notice', line: r.message }
    case 'blocked':
      return { ...base, where: 'notice', line: blockedText(r.ruleMessage) }
    case 'sign_in':
      return { ...base, where: 'sign_in', line: 'Your session ended. Log in again to continue.' }
    case 'app':
      return { ...base, where: 'app', line: r.message }
    case 'denied':
      return { ...base, where: 'notice', line: 'This is not here, or you cannot open it.' }
    case 'offline':
      return {
        ...base,
        where: 'connection',
        line: 'No answer from the server. Check your connection and try again.',
      }
    case 'unknown':
      return { ...base, where: 'notice', line: r.message }
  }
}

// The line under `field`, when the refusal is about it.
export const fieldLine = (r: Refusal | null, field: string): string | null =>
  r !== null && r.fields.includes(field) ? r.message : null

// The handler for a failure of work nobody is waiting on (marking something read, revoking a
// token on the way out, a background refresh): the next sync does it again, so the person is not
// told, but the failure is recorded with what it was and why. A request that got no answer is
// left to the connection state the app already shows. `fallback` is what the caller goes on with.
export function background<const W extends string>(
  what: string extends W ? never : W
): (error: unknown) => undefined
export function background<const W extends string, F>(
  what: string extends W ? never : W,
  fallback: F
): (error: unknown) => F
export function background<const W extends string, F>(
  what: string extends W ? never : W,
  fallback?: F
) {
  return (error: unknown) => {
    const refusal = refusalOf(error)
    if (refusal.kind !== 'offline') logWarn(what, label(refusal.kind), cause(error))
    return fallback
  }
}
