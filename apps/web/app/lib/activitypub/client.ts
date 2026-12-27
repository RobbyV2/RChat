import type { ApAccount, ApInteraction, ApPost, OkResp } from '../api/gen'
import { ask, ops, sendTo, type Ask } from '../asks'
import type { AccountSession } from '../client/session'
import { cell } from '../place/live'
import { homeHost, serverHost } from '../remote/servers'
import {
  checkedPage,
  handleOf,
  pageSize,
  parseHandle,
  readable,
  textIssue,
  viewer,
  type Permissions,
} from './model'

export type Interaction = ApInteraction
export type Reaction = 'like' | 'announce'
export type ActivityPubClient = ReturnType<typeof activityPub>

function checkedText(raw: string) {
  const problem = textIssue(raw)
  if (problem) throw new Error(problem)
  return raw.trim()
}

function confirmed(result: OkResp) {
  if (!result.ok) throw new Error('The server could not save your change.')
}

function updated(original: ApAccount, result: ApAccount) {
  if (original.id !== result.id) throw new Error('The server answered for a different account.')
  return result
}

// Bind every request and response, including a queued action's confirmation,
// to the login and origin the person selected in the feed.
export function activityPub(account: AccountSession, can: Permissions, samePolicy: () => boolean) {
  const session = account.lifetime.sessionMark()
  const username = viewer(account.store.getState())
  const origin = account.conn.origin
  const revision = cell(0)
  const current = () =>
    !!username &&
    !session.aborted &&
    session === account.lifetime.sessionMark() &&
    account.conn.origin === origin &&
    account.mode !== 'parked' &&
    samePolicy() &&
    viewer(account.store.getState()) === username
  function requireAccess(allowed: boolean) {
    if (!allowed) throw new Error('Your social settings don’t allow this action.')
  }
  async function send<T>(request: Ask<T>, signal = session) {
    const check = () => {
      signal.throwIfAborted()
      if (!current()) throw new Error('Your account changed. Open the feed again.')
    }
    check()
    const result = await sendTo(account, request)
    check()
    return result
  }
  function pageArgs(cursor: string | null, stop: AbortSignal) {
    return {
      query: { cursor, limit: pageSize },
      signal: AbortSignal.any([session, stop]),
    }
  }
  async function write<T, U>(request: Ask<T>, verify: (value: T) => U) {
    const result = verify(await send(request))
    revision.set(n => n + 1)
    return result
  }
  async function react(post: string, kind: Reaction, active: boolean) {
    requireAccess(!active || (can.feed && can[kind]))
    const body = { post, kind, active }
    await write(ask.call(ops.activitypub_reaction, { body, signal: session }), confirmed)
  }

  return {
    can,
    revision,
    current,
    react,
    async posts(cursor: string | null, stop: AbortSignal) {
      requireAccess(can.feed)
      const args = pageArgs(cursor, stop)
      const page = await send(ask.call(ops.activitypub_feed, args), args.signal)
      const result = checkedPage(page.posts, page.next, cursor, post => post.activity)
      return { ...result, items: result.items.filter(readable) }
    },
    async accounts(cursor: string | null, stop: AbortSignal) {
      const args = pageArgs(cursor, stop)
      const page = await send(ask.call(ops.activitypub_accounts, args), args.signal)
      return checkedPage(page.accounts, page.next, cursor, actor => actor.id)
    },
    async interactions(cursor: string | null, stop: AbortSignal) {
      const args = pageArgs(cursor, stop)
      const page = await send(ask.call(ops.activitypub_interactions, args), args.signal)
      return checkedPage(page.interactions, page.next, cursor, item => item.id)
    },
    async discover(raw: string, stop: AbortSignal) {
      requireAccess(can.receive)
      const handle = parseHandle(raw)
      if (!handle) throw new Error('Enter an address like @name@server.example.')
      const host = handle.split('@')[1]
      if (
        host === serverHost(account.conn.host) ||
        host === serverHost(homeHost(account.store.getState()))
      )
        throw new Error('Use People to find accounts on your own server.')
      const signal = AbortSignal.any([session, stop])
      const request = ask.call(ops.activitypub_discover, { body: { handle }, signal })
      const actor = await send(request, signal)
      if (!actor.id || handleOf(actor).toLowerCase() !== handle.toLowerCase())
        throw new Error('The server answered for a different account.')
      return actor
    },
    async follow(actor: ApAccount, follow: boolean) {
      requireAccess(!follow || (can.follow && !actor.blocked))
      const body = { actor: actor.id, follow }
      return write(ask.call(ops.activitypub_follow, { body, signal: session }), next =>
        updated(actor, next)
      )
    },
    async moderate(actor: ApAccount, kind: 'mute' | 'block', active: boolean) {
      const body = { actor: actor.id, kind, active }
      return write(ask.call(ops.activitypub_moderate, { body, signal: session }), next =>
        updated(actor, next)
      )
    },
    async reply(post: ApPost, text: string) {
      requireAccess(can.feed && can.reply && readable(post))
      const body = { post: post.id, body: checkedText(text), publish: true }
      await write(ask.call(ops.activitypub_reply, { body, signal: session }), confirmed)
    },
    async report(target: ApAccount | ApPost, text: string) {
      requireAccess(
        'author' in target ? can.feed && readable(target) : can.receive && !target.blocked
      )
      const object =
        'author' in target ? { actor: target.author.id, post: target.id } : { actor: target.id }
      const body = { ...object, note: checkedText(text) }
      confirmed(await send(ask.call(ops.activitypub_report, { body, signal: session })))
    },
    async withdraw(item: Interaction) {
      if (item.kind === 'like' || item.kind === 'announce')
        return react(item.post, item.kind, false)
      if (item.kind !== 'reply') throw new Error('Unknown interaction.')
      const body = { id: item.id }
      await write(ask.call(ops.activitypub_remove_reply, { body, signal: session }), confirmed)
    },
  }
}
