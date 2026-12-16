import { loaded, sharedRules } from '../perms'
import { loadPermissionRules } from '../perms_load'
import type { TrustKind } from './policy'

// The client's trust-token rules, shared with every other client (`crates/pow` feature `client`,
// in the module `perms.ready()` loads): renewal, the server's clock, what a refused request does
// next, and the socket's trust frames. This file only carries values across.

export interface TokenLife {
  expiresAt: number
  renewAt: number
  budget: number
  remaining: number
}

const life = (t: TokenLife) => [t.expiresAt, t.renewAt, t.budget, t.remaining] as const

// Whether the rules can be used now; `trustRulesReady` resolves once they can.
export const trustRulesLoaded = loaded

export const trustRulesReady = (): Promise<void> => loadPermissionRules()

export const usable = (t: TokenLife, serverNow: number): boolean =>
  sharedRules().trust_usable(...life(t), serverNow)

export const expired = (t: TokenLife, serverNow: number): boolean =>
  sharedRules().trust_expired(t.expiresAt, serverNow)

export const renewDue = (t: TokenLife, serverNow: number): boolean =>
  sharedRules().trust_renew_due(...life(t), serverNow)

export const renewInMs = (t: TokenLife, serverNow: number): number =>
  sharedRules().trust_renew_in_ms(...life(t), serverNow)

// What an answer said about the token: `X-Trust-Remaining` and `X-Trust-Renew`.
export const answered = (
  t: TokenLife,
  remaining: string | null,
  renew: string | null
): { remaining: number; renewAt: number } => {
  const [left, renewAt] = sharedRules().trust_answered(
    ...life(t),
    remaining ?? undefined,
    renew ?? undefined
  )
  return { remaining: left, renewAt }
}

export const clockSample = (date: string | null, now: number): number | null =>
  date === null ? null : (sharedRules().trust_clock_sample(date, now) ?? null)

export const keepSample = (samples: readonly number[], sample: number): number[] => [
  ...sharedRules().trust_keep_sample(Float64Array.from(samples), sample),
]

export const clockOffset = (samples: readonly number[]): number =>
  sharedRules().trust_clock_offset(Float64Array.from(samples))

const KINDS: readonly (TrustKind | null)[] = [null, 'general', 'signin']

// `X-Trust-Required`: the token the route takes and the least work the next solve asks for.
export const required = (
  header: string | null
): { kind: TrustKind; level: number | null } | null => {
  if (header === null) return null
  const kind = KINDS[sharedRules().trust_required_kind(header)] ?? null
  return kind && { kind, level: sharedRules().trust_required_level(header) ?? null }
}

export const wantsToken = (
  pow: boolean,
  who: string,
  signin: boolean,
  kind: TrustKind,
  signedIn: boolean
): boolean => sharedRules().trust_wants(pow, who, signin, kind === 'signin', signedIn)

// One request's place in the rules: the token it sends, whether the instance wants one, the
// least work asked, and what was tried. Made by `startRetry`, moved on by `afterAnswer`.
export interface RetryState {
  bits: number
  kind: TrustKind
  wanted: boolean
  minWork: number | null
  declined: boolean
}

const stateOf = (bits: number, minWork: number | null): RetryState => ({
  bits,
  kind: bits & 1 ? 'signin' : 'general',
  wanted: (bits & 2) !== 0,
  minWork,
  declined: (bits & 16) !== 0,
})

export const startRetry = (kind: TrustKind, wanted: boolean): RetryState =>
  stateOf(sharedRules().trust_retry_new(kind === 'signin', wanted), null)

export const declined = (s: RetryState): RetryState =>
  stateOf(sharedRules().trust_retry_declined(s.bits), s.minWork)

export type RetryStep =
  | { send: true; afterMs: number; dropToken: boolean }
  | { send: false; waitSecs: number | null; dropToken: boolean }

export interface Answer {
  status: number
  required: string | null
  retryAfter: string | null
  carried: boolean
}

export const afterAnswer = (s: RetryState, a: Answer): [RetryState, RetryStep] => {
  const [bits, minWork, send, drop, afterMs, wait] = sharedRules().trust_retry_answered(
    s.bits,
    s.minWork ?? NaN,
    a.status,
    a.required ?? undefined,
    a.retryAfter ?? undefined,
    a.carried
  )
  const next = stateOf(bits, Number.isNaN(minWork) ? null : minWork)
  const dropToken = drop === 1
  return [
    next,
    send === 1
      ? { send: true, afterMs, dropToken }
      : { send: false, waitSecs: Number.isNaN(wait) ? null : wait, dropToken },
  ]
}

export const trustFrame = (token: string): string => sharedRules().trust_frame(token)

export type Reopen = 'usual' | 'slowly' | 'solve'

const REOPEN: readonly Reopen[] = ['usual', 'slowly', 'solve']

// After a socket closed: `refused` when the server said `trust_required` on it first.
export const reopen = (code: number, refused: boolean): Reopen =>
  REOPEN[sharedRules().trust_reopen(code, refused)] ?? 'usual'

export const renewsOn = (frameType: string): boolean => sharedRules().trust_renews_on(frameType)

export const closeTrust = (): number => sharedRules().trust_close_code()
