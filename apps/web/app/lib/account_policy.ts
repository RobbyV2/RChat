import { ask, ops, sendTo } from './asks'
import type { ResultOf } from './api/ops'
import type { AccountSession } from './client/session'
import type { Cancel } from './clock'
import { background, missing } from './api_errors'
import { siteDefaults, withPolicy } from './policy'

export type AccountPolicy = ResultOf<typeof ops.account_policy>
export type AccountRules = {
  username: string
  session: AbortSignal
  value: AccountPolicy
  // When leaving auto-joins is disabled, membership checks must cover more
  // than the first page. Do not retain additional display names.
  locked?: ReadonlySet<string>
}

export { policyOf, messageLimit, uploadLimit } from './policy'

async function lockedServers(account: AccountSession, rules: AccountRules, signal: AbortSignal) {
  let page = rules.value.auto_join
  const keys = new Set(page.items.map(item => item.key))
  const size = page.count
  while (page.more && keys.size < size && !signal.aborted) {
    const cursor = page.items.at(-1)?.key
    if (!cursor) return
    page = await sendTo(
      account,
      ask.call(ops.account_policy_servers, { query: { list: 'auto_join', cursor }, signal })
    )
    const before = keys.size
    for (const { key } of page.items) keys.add(key)
    if (keys.size === before) return
  }
  if (!signal.aborted && account.store.getState().accountRules === rules)
    account.store.setState({ accountRules: { ...rules, locked: keys } })
}

// The policy is per login. A refresh may complete after sign-out or an account
// switch. Keep the last good answer on transient errors, clear it on a 404.
export function startAccountPolicy(account: AccountSession) {
  const { store, lifetime } = account
  let active: AbortController | undefined
  let unsupported: AbortSignal | undefined
  let pending: { cancel: Cancel; due: number } | undefined
  let reloadLocks = false
  const refresh = () => {
    pending?.cancel()
    pending = undefined
    active?.abort()
    const s = store.getState()
    const username = s.me?.username
    const session = lifetime.sessionMark()
    if (!username || s.guest || s.authExpired || s.signedOut || unsupported === session) {
      if (s.accountRules || s.policyPending) store.setState(withPolicy(s, null))
      return
    }
    if (
      !s.policyPending &&
      (s.accountRules?.session !== session || s.accountRules.username !== username)
    )
      store.setState(withPolicy(s, null, siteDefaults(s), true))
    if (!s.token) return
    const request = new AbortController()
    active = request
    const signal = AbortSignal.any([session, request.signal])
    const current = () =>
      !signal.aborted && active === request && store.getState().me?.username === username
    void sendTo(account, ask.call(ops.account_policy, { signal })).then(
      value => {
        if (!current()) return
        const now = store.getState()
        // A revision alone misses changes to site defaults and membership.
        let rules = now.accountRules
        if (
          !rules ||
          rules.session !== session ||
          rules.username !== username ||
          JSON.stringify(value) !== JSON.stringify(rules.value)
        ) {
          rules = { username, session, value }
          store.setState(withPolicy(now, rules))
        }
        if (
          value.values.server_leave === false &&
          value.auto_join.more &&
          (!rules.locked || reloadLocks)
        )
          // On a failed page keep the first page's locks and retry on the next refresh.
          void lockedServers(account, rules, signal)
            .then(() => {
              if (current()) reloadLocks = false
            })
            .catch(background('reading account server locks failed'))
        else reloadLocks = false
      },
      e => {
        if (current() && missing(e)) {
          unsupported = session
          store.setState(withPolicy(store.getState(), null))
        }
      }
    )
  }
  const stagger = (scope: 'account' | 'profile' | 'all') => {
    // Invalidate before waiting. Even a late 404 must not undo a newer hint.
    active?.abort()
    reloadLocks = true
    const delay = Math.random() * (scope === 'account' ? 1000 : 30_000)
    const due = account.time.elapsed() + delay
    if (pending && pending.due <= due) return
    pending?.cancel()
    const session = lifetime.sessionMark()
    const cancel = account.time.after(delay, () => {
      pending = undefined
      if (!session.aborted) refresh()
    })
    pending = { cancel, due }
  }
  const stop = store.subscribe((s, before) => {
    // A login can outlast a rolling upgrade. A 404 from the previous
    // release must not suppress the new instance's policy indefinitely.
    const upgraded = s.instance && before.instance && s.instance.version !== before.instance.version
    const hint = s.policyHint !== before.policyHint ? s.policyHint?.scope : undefined
    if (upgraded || hint) unsupported = undefined
    if (
      upgraded ||
      s.me?.username !== before.me?.username ||
      s.guest !== before.guest ||
      s.authExpired !== before.authExpired ||
      s.token !== before.token ||
      s.signedOut !== before.signedOut ||
      (s.wsStatus === 'green' && before.wsStatus !== 'green')
    )
      refresh()
    else if (hint && s.me && !s.guest && s.token) stagger(hint)
    else if (
      siteDefaults(s) !== siteDefaults(before) ||
      (!pending && s.policyRevision !== before.policyRevision)
    )
      refresh()
  })
  const wake = () => {
    if (document.visibilityState === 'visible' && account.mode === 'shown') refresh()
  }
  const timer = account.time.every(60_000, wake)
  window.addEventListener('focus', wake)
  document.addEventListener('visibilitychange', wake)
  refresh()
  return () => {
    stop()
    timer()
    pending?.cancel()
    window.removeEventListener('focus', wake)
    document.removeEventListener('visibilitychange', wake)
    active?.abort()
  }
}
