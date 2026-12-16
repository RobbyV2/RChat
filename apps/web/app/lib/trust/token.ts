import type { TrustKind } from './policy'
import { jsonObject, jsonOr } from '../schema'
import * as rules from './rules'

// A trust token as a session keeps it, and how it is stored. Times are Unix seconds, as the API
// gives them; the rules about them (`rules.ts`) take the server's clock in milliseconds.

export interface Trust {
  token: string
  kind: TrustKind
  expiresAt: number
  budget: number
  remaining: number
  renewAt: number
}

interface Headers {
  get(name: string): string | null
}

const record = (value: unknown): Record<string, unknown> | null =>
  typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null

const count = (value: unknown): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 0

const trustOf = (
  token: unknown,
  kind: unknown,
  expiresAt: unknown,
  budget: unknown,
  remaining: unknown,
  renewAt: unknown
): Trust | null =>
  typeof token === 'string' &&
  token.startsWith('t1.') &&
  (kind === 'general' || kind === 'signin') &&
  count(expiresAt) &&
  count(budget) &&
  count(remaining) &&
  count(renewAt)
    ? { token, kind, expiresAt, budget, remaining, renewAt }
    : null

export const serialize = (t: Trust): string =>
  JSON.stringify({
    v: 1,
    token: t.token,
    kind: t.kind,
    expiresAt: t.expiresAt,
    budget: t.budget,
    remaining: t.remaining,
    renewAt: t.renewAt,
  })

export const parseStored = (raw: string | null): Trust | null => {
  if (!raw) return null
  try {
    const s = record(jsonOr(raw, jsonObject, null))
    if (!s || s.v !== 1) return null
    return trustOf(s.token, s.kind, s.expiresAt, s.budget, s.remaining, s.renewAt)
  } catch {
    return null
  }
}

// The answer of `POST /pow/token`.
export const fromTokenAnswer = (answer: unknown): Trust | null => {
  const a = record(answer)
  return a ? trustOf(a.token, a.kind, a.expires_at, a.budget, a.budget, a.renew_at) : null
}

// The `trust` field of a sign-in answer: a general token for the new session.
export const fromSignIn = (answer: unknown): Trust | null => {
  const t = record(record(answer)?.trust)
  return t ? trustOf(t.token, 'general', t.expires_at, t.budget, t.budget, t.renew_at) : null
}

// What a paid response says: `X-Trust-Remaining`, and `X-Trust-Renew: 1` makes the renewal due.
export const fromHeaders = (t: Trust, headers: Headers): Trust => {
  const seen = rules.answered(t, headers.get('x-trust-remaining'), headers.get('x-trust-renew'))
  return seen.remaining === t.remaining && seen.renewAt === t.renewAt ? t : { ...t, ...seen }
}

export const expired = (t: Trust, serverNow: number): boolean => rules.expired(t, serverNow)

export const usable = (t: Trust, serverNow: number): boolean => rules.usable(t, serverNow)

export const renewDue = (t: Trust, serverNow: number): boolean => rules.renewDue(t, serverNow)

// How far the server's clock is ahead of this device, from a response's `Date` header.
export const clockOffset = (dateHeader: string | null, now: number): number | null =>
  rules.clockSample(dateHeader, now)

export const pushOffset = (samples: readonly number[], sample: number): number[] =>
  rules.keepSample(samples, sample)

// The median of the samples kept; 0 before the first.
export const offsetOf = (samples: readonly number[]): number =>
  samples.length === 0 ? 0 : rules.clockOffset(samples)
