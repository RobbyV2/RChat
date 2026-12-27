import type { ResultOf } from '../api/ops'
import { ask, ops, sendTo, type Ask } from '../asks'
import type { AccountSession } from '../client/session'
import { notFound, Refused } from '../refusal'
import type { RChatState } from '../store_types'
import type { InstalledApp } from './installed'
import { recordViewer } from './record_tools'

type Links = ResultOf<typeof ops.app_links>
export type Link = Links['links'][number]
export type Decision = 'approve' | 'pause' | 'end' | 'offer' | 'describe'

export function linkViewer(state: RChatState, app: InstalledApp, now: number) {
  return app.dm == null && state.settings.app_links === true ? recordViewer(state, app, now) : null
}

// Only explain the simple rules we can describe exactly. Keep the actual rule
// on screen for review, including any extra conditions on the source record.
export function readership(rule: string) {
  const value = rule.trim()
  if (value === 'me.member' || value === 'true') return 'All members who can open the app'
  if (value === 'me.owner') return 'The server owner'
  if (value === 'me.admin') return 'Members who can manage apps'
  if (value === 'false') return 'No members'
  const role = /^me\.role\("([a-zA-Z][a-zA-Z0-9_]{0,39})"\)$/.exec(value)
  return role ? 'Members with the ' + role[1] + ' role' : 'The audience depends on the rule'
}

export function sourceCondition(rule: string, name: string) {
  const clause = rule.trim().replace(/^(?:author == me|me\.member)\s*\|\|\s*/, '')
  const term = clause.startsWith('(') && clause.endsWith(')') ? clause.slice(1, -1).trim() : clause
  const principal = 'me.link(' + JSON.stringify(name) + ')'
  if (term === principal) return 'The named link can read all records in this collection.'
  if (term.startsWith(principal)) {
    const check = /^\s*&&\s*([a-z][a-z0-9_]{0,39})$/.exec(term.slice(principal.length))
    if (check) return 'Only records with ' + check[1] + ' set to true qualify.'
  }
  return 'The named link must pass this read rule.'
}

export function canConsent(link: Link) {
  return (
    !link.approved &&
    (link.origin
      ? link.state === 'remote_review'
      : link.state === 'review' || link.state === 'paused') &&
    link.generation > 0 &&
    link.peer_revision > 0 &&
    link.sends.length + link.receives.length > 0 &&
    [...link.sends, ...link.receives].every(route => route.records != null && route.members != null)
  )
}

export function appLinks(account: AccountSession, app: InstalledApp) {
  const session = account.lifetime.sessionMark()
  const current = () => linkViewer(account.store.getState(), app, account.time.now())
  const viewer = current()
  const { id, server, revision } = app
  const path = { app: id }
  async function request<T>(stop: AbortSignal, build: (signal: AbortSignal) => Ask<T>) {
    const signal = AbortSignal.any([session, stop])
    const check = () => {
      signal.throwIfAborted()
      if (
        !viewer ||
        viewer !== current() ||
        account.mode !== 'shown' ||
        session !== account.lifetime.sessionMark() ||
        app.server !== server ||
        app.revision !== revision ||
        app.id !== id
      )
        throw new Refused(notFound())
    }
    check()
    try {
      return await sendTo(account, build(signal))
    } finally {
      check()
    }
  }
  return {
    session,
    async read(stop: AbortSignal, record?: string) {
      const result = await request(stop, signal =>
        ask.call(ops.app_links, { path, query: { record }, signal })
      )
      if (result.links.some(link => link.revision !== revision))
        throw new Error('This app changed. Reopen it to review its links.')
      return result
    },
    offer(name: string, peer: number, stop: AbortSignal, origin?: string) {
      if (origin !== undefined) {
        if (
          !/^https:\/\/[a-z0-9.-]+(?::[1-9][0-9]{0,4})?$/.test(origin) ||
          !Number.isSafeInteger(peer) ||
          peer <= 0
        )
          throw new Error('Enter an HTTPS instance origin and its installation number.')
        return request(stop, signal =>
          ask.call(ops.app_link_remote, {
            path,
            body: {
              name,
              peer,
              origin,
              decision: 'offer',
              revision,
              peer_revision: 0,
              generation: 0,
            },
            signal,
          })
        )
      }
      if (!Number.isSafeInteger(peer) || peer <= 0 || peer === id)
        throw new Error('Enter a different local installation number.')
      return request(stop, signal =>
        ask.call(ops.app_link_offer, { path, body: { name, peer }, signal })
      )
    },
    decide(link: Link, decision: Decision, stop: AbortSignal) {
      if (
        link.revision !== revision ||
        (decision === 'approve' &&
          !canConsent(link) &&
          !(
            link.origin &&
            link.approved &&
            ['remote_review', 'remote_consented'].includes(link.state)
          ))
      )
        throw new Error('Review the latest contract before approving.')
      if (link.origin) {
        const origin = link.origin
        return request(stop, signal =>
          ask.call(ops.app_link_remote, {
            path,
            signal,
            body: {
              id: link.id,
              origin,
              name: link.name,
              peer: link.peer,
              decision,
              generation: link.generation,
              revision,
              peer_revision: link.peer_revision,
            },
          })
        )
      }
      if (decision === 'offer' || decision === 'describe') throw new Refused(notFound())
      return request(stop, signal =>
        ask.call(ops.app_link_decide, {
          path: { ...path, link: link.id },
          body: {
            decision,
            generation: link.generation,
            revision: link.revision,
            peer_revision: link.peer_revision,
          },
          signal,
        })
      )
    },
  }
}
