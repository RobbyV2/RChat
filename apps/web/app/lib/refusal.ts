// Refusals the device decides (P2P rooms, apps) in the shape the server sends them: the error
// body of the API (`ApiErrorBody`), so a notice reads one type from either side.
import type { ApiErrorBody, Reason, ReasonKind } from './api/gen'

export type { ApiErrorBody as Refusal, Reason, ReasonKind } from './api/gen'

const NONE = {
  control: null,
  value: null,
  field: null,
  retry_after: null,
  until: null,
  channel: null,
  problems: null,
  device: null,
  epoch: null,
  detail: null,
}

// A reason of `kind` with the parts it names; the others are null, as the server sends them.
export const reason = (kind: ReasonKind, parts: Partial<Omit<Reason, 'kind'>> = {}): Reason => ({
  ...NONE,
  ...parts,
  kind,
})

export const refusal = (error: string, why: Reason | null = null): ApiErrorBody => ({
  error,
  reason: why,
  rule_message: null,
  second_factor: null,
  setup: null,
})

// A refusal thrown by code on this device, which `refusalOf` reads like a server's.
export class Refused extends Error {
  constructor(readonly refusal: ApiErrorBody) {
    super(refusal.error)
    this.name = 'Refused'
  }
}

export const notFound = (): ApiErrorBody => refusal('Not found')

export const invalid = (field: string, what: string): ApiErrorBody =>
  refusal(`${field} ${what}.`, reason('invalid', { field }))

export const invalidLine = (field: string, line: string): ApiErrorBody =>
  refusal(line, reason('invalid', { field }))

export const conflict = (what: string): ApiErrorBody => refusal(what, reason('conflict'))

export const offAccount = (control: string, text: string): ApiErrorBody =>
  refusal(text, reason('off_account', { control }))

export const offSite = (control: string, text: string): ApiErrorBody =>
  refusal(text, reason('off_site', { control }))

export const offServer = (control: string, text: string): ApiErrorBody =>
  refusal(text, reason('off_server', { control }))

export const offChannel = (control: string, text: string): ApiErrorBody =>
  refusal(text, reason('off_channel', { control }))

export const offApp = (control: string, text: string): ApiErrorBody =>
  refusal(text, reason('off_app', { control }))

export const unavailable = (control: string, text: string, retry?: number): ApiErrorBody =>
  refusal(text, reason('unavailable', { control, retry_after: retry ?? null }))

export const rate = (control: string, retry: number, text: string): ApiErrorBody =>
  refusal(text, reason('rate', { control, retry_after: retry }))

export const capacity = (control: string, retry: number, text: string): ApiErrorBody =>
  refusal(text, reason('capacity', { control, retry_after: retry }))

// Locked by a moderator until `until` (unix seconds).
export const locked = (until: number, text: string): ApiErrorBody =>
  refusal(text, reason('locked', { until }))

// A permission the caller lacks: `control` is the permission's name, or `rank`, `member` or
// `author`.
export const perm = (control: string, text: string): ApiErrorBody =>
  refusal(text, reason('perm', { control }))
