import { ops, type ReAuthBody } from './api/gen'
import { asked, operation } from './asks'

export type { AccountSession as SignedInDevice } from './api/gen'

export const sessionPage = (cursor: string | null, signal: AbortSignal) =>
  asked(
    operation(ops.account_sessions, { query: { cursor: cursor ?? undefined }, signal }),
    page => ({
      items: page.sessions,
      next: page.next_cursor ?? null,
    })
  )

export const newSignIn = (signal: AbortSignal) =>
  asked(operation(ops.session_notice, { signal }), reply => reply.notice ?? null)

export const dismissSignIn = (id: string) => operation(ops.dismiss_session_notice, { body: { id } })

// A null handle signs out all sessions except the one proving the request.
export const signOutSessions = (id: string | null, reauth: ReAuthBody, removeE2ee = false) =>
  id === null
    ? operation(ops.sign_out_others, {
        body: { reauth, ...(removeE2ee ? { remove_e2ee: true } : {}) },
      })
    : operation(ops.revoke_session, { path: { id }, body: { reauth } })
