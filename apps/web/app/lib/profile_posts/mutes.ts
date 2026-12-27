import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { cell, type Live } from '../place/live'
import { accountUsername } from '../qualified'

const empty: ReadonlySet<string> = new Set()
const sources = new WeakMap<AbortSignal, ReturnType<typeof muted>>()

function muted(account: AccountSession, session: AbortSignal) {
  const value = cell<ReadonlySet<string>>(empty)
  const owner = account.store.getState().me?.username
  const active = () => {
    const s = account.store.getState()
    return (
      !!owner &&
      owner === s.me?.username &&
      !s.guest &&
      !s.streamer &&
      !s.signedOut &&
      !s.authExpired &&
      !session.aborted &&
      session === account.lifetime.sessionMark()
    )
  }
  let readers = 0
  let request: AbortController | undefined
  let loaded = false
  const pending = new Map<string, boolean>()
  function refresh() {
    if (!active() || !ops.profile_posts_muted || request || loaded) return
    const load = new AbortController()
    request = load
    const signal = AbortSignal.any([session, load.signal])
    void sendTo(account, ask.call(ops.profile_posts_muted, { signal }))
      .then(
        names => {
          if (request !== load || signal.aborted || !active()) return
          const next = new Set(names.map(accountUsername).filter((n): n is string => !!n))
          // Only a successful mutation may win against a slow initial GET.
          for (const [name, on] of pending) {
            if (on) next.add(name)
            else next.delete(name)
          }
          pending.clear()
          loaded = true
          value.set(next)
        },
        () => {}
      )
      .finally(() => {
        if (request === load) request = undefined
      })
  }
  session.addEventListener(
    'abort',
    () => {
      request?.abort()
      value.set(empty)
      pending.clear()
    },
    { once: true }
  )
  const live: Live<ReadonlySet<string>> = {
    get: () => (active() ? value.get() : empty),
    initial: () => empty,
    subscribe(fn) {
      const off = value.subscribe(fn)
      readers++
      refresh()
      return () => {
        off()
        if (--readers === 0) {
          request?.abort()
          request = undefined
          loaded = false
        }
      }
    },
  }
  async function change(author: string, on: boolean, server?: string | null) {
    const username = accountUsername(author)
    if (!active() || !username || username === owner) throw Error('This account changed.')
    const path = { username }
    if (on)
      await sendTo(
        account,
        ask.call(ops.profile_posts_mute, { path, query: { server }, signal: session })
      )
    else await sendTo(account, ask.call(ops.profile_posts_unmute, { path, signal: session }))
    if (!active()) throw Error('This account changed.')
    const next = new Set(value.get())
    if (on) next.add(username)
    else next.delete(username)
    if (!loaded) pending.set(username, on)
    value.set(next)
  }
  return { live, change }
}

function source(account: AccountSession) {
  const session = account.lifetime.sessionMark()
  let found = sources.get(session)
  if (!found) sources.set(session, (found = muted(account, session)))
  return found
}

export function mutedAuthors(account: AccountSession): Live<ReadonlySet<string>> {
  return source(account).live
}

export function mutePosts(
  account: AccountSession,
  author: string,
  on: boolean,
  server?: string | null
) {
  return source(account).change(author, on, server)
}
