import type { Action, ActionCtx, Args, Feedback } from '../actions/types'
import type { AccountSession } from '../client/session'
import type { FeedbackSpan, Notice } from '../api/gen'
import type { Method } from '../openapi'
import type { P2pApp } from '../p2p/app/runtime'
import type { LogOutcome } from './types'

export type Activity =
  | { kind: 'action'; action: Action; ctx: ActionCtx; args: Args }
  | { kind: 'press'; peer?: P2pApp; server: string }
  | { kind: 'api'; method: Method; template: string; queryKeys: string[] }
  | {
      kind: 'notice'
      peer?: P2pApp
      notice: Pick<Notice, 'kind' | 'server' | 'channel_id' | 'text'> & {
        spans?: FeedbackSpan[] | null
      }
    }

export type Finish = (outcome: LogOutcome, reply?: Feedback | number) => void
type Start = (activity: Activity) => Finish | undefined

const sessions = new WeakMap<AccountSession, Start>()

export function listen(acct: AccountSession, start: Start) {
  if (sessions.has(acct)) throw new Error('The command log is already open')
  sessions.set(acct, start)
  return () => {
    if (sessions.get(acct) === start) sessions.delete(acct)
  }
}

// No observer until the owner opens its log. A local failure must never affect an action.
export function begin(acct: AccountSession, event: () => Activity): Finish | undefined {
  const start = sessions.get(acct)
  if (!start) return
  try {
    const finish = start(event())
    if (!finish) return
    let done = false
    return (outcome, reply) => {
      if (done || sessions.get(acct) !== start) return
      done = true
      try {
        finish(outcome, reply)
      } catch {
        // The command's own result wins.
      }
    }
  } catch {
    return
  }
}
