import type { SecondFactorReq } from '../api/gen'
import { refusalOf, secondFactorOf } from '../api_errors'
export { rememberedDevice } from '../client/credentials'
import { next, type Step } from './second_factor'

export type CodeStep = Extract<Step, { step: 'code' }>

export const signInFailure = (prior: Step, error: unknown) => {
  const r = refusalOf(error)
  const challenge = secondFactorOf(error)
  return next(prior, r.status ?? 0, {
    error: r.message,
    ...(r.kind === 'invalid' || r.kind === 'rate' || r.kind === 'sign_in'
      ? { reason: { kind: r.kind, field: r.fields[0], retry_after: r.retryAfter ?? undefined } }
      : {}),
    ...(challenge ? { second_factor: challenge, tries_left: challenge.tries_left } : {}),
  })
}

export type FinishSignIn = (body: SecondFactorReq, current: () => boolean) => Promise<void>
