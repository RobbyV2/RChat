import { ask, ops, sendTo, type Ask } from '../asks'
import type { AccountSession } from '../client/session'
import { notFound, Refused } from '../refusal'
import type { RChatState } from '../store_types'
import type { CoeditSource } from './coedit'
import type { InstalledApp } from './installed'
import { recordViewer, workspaceUser } from './record_tools'

export function coeditViewer(s: RChatState, app: InstalledApp | undefined, now: number) {
  if (app) return recordViewer(s, app, now)
  return s.settings.workspace_apps ? workspaceUser(s) : null
}

// Bind all three operations to the same installation, account and session.
// The record version can advance without changing the identity of the editor.
export function coeditSource(
  account: AccountSession,
  path: { app: number; rec: string; field: string },
  app?: InstalledApp
): CoeditSource {
  const session = account.lifetime.sessionMark()
  const current = () => coeditViewer(account.store.getState(), app, account.time.now())
  const viewer = current()
  const revision = app?.revision
  const server = app?.server
  const dm = app?.dm
  const allowed = () =>
    !session.aborted &&
    session === account.lifetime.sessionMark() &&
    !!viewer &&
    current() === viewer &&
    account.mode === 'shown' &&
    (!app ||
      (app.id === path.app && app.revision === revision && app.server === server && app.dm === dm))
  const request = <T>(stop: AbortSignal, build: (signal: AbortSignal) => Ask<T>) => {
    const signal = AbortSignal.any([session, stop])
    const guard = () => {
      signal.throwIfAborted()
      if (!allowed()) throw new Refused(notFound())
    }
    guard()
    return sendTo(account, build(signal)).finally(guard)
  }
  return {
    watch(withdraw) {
      const check = () => {
        if (!allowed()) withdraw()
      }
      check()
      return account.store.subscribe(check)
    },
    read: (stop, since) =>
      request(stop, signal =>
        ask.call(ops.doc_state, {
          path,
          signal,
          ...(since && { query: { since } }),
        })
      ),
    write: (stop, body) => request(stop, signal => ask.call(ops.doc_edit, { path, signal, body })),
    values: stop =>
      request(stop, signal =>
        ask.call(ops.sheet_values, {
          path: { app: path.app, book: path.rec },
          query: { field: path.field },
          signal,
          timeoutMs: 15000,
        })
      ),
  }
}
