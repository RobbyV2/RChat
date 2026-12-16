import type { AccountSession } from '../client/session'
import type { Cancel } from '../clock'
import { solverDevice } from './device'
import type { Priority } from './queue'

// Renews an account's general token before it runs out (at 80% of its life or budget), while
// the device setting allows it: the shown account first, other live accounts after it; light
// and parked accounts renew when a request needs a token. Only the tab leading the account (or
// the shown, visible one) renews; the others read the new token from storage. A new token
// moves the account's socket to it.
export const keepRenewed = (acct: AccountSession): (() => void) => {
  const holder = acct.conn.trust
  let timer: Cancel | null = null
  let stopped = false
  const priority = (): Priority | null => {
    if (!solverDevice.read().renewAhead) return null
    if (acct.mode === 'shown') return 'renew-shown'
    return acct.mode === 'live' ? 'renew-other' : null
  }
  const leads = () => {
    const s = acct.store.getState()
    const name = s.token ? (s.me?.username ?? null) : null
    const visible = typeof document === 'undefined' || document.visibilityState === 'visible'
    return acct.tabLock.holds(acct.conn.origin, name) || (acct.mode === 'shown' && visible)
  }
  const schedule = () => {
    timer?.()
    timer = null
    const ms = holder.renewInMs()
    if (stopped || ms === null) return
    timer = acct.time.after(ms, () => void renew())
  }
  const renew = async () => {
    timer = null
    const p = priority()
    if (p && leads() && holder.wants('general')) {
      const before = holder.token('general')?.token ?? null
      const token = await holder.fresh(p)
      if (stopped) return
      if (token && token !== before) acct.conn.ws.renewTrust(token)
    }
    // Asked again in a minute when nothing changed (another tab may lead, or the tab was
    // hidden), so a due token is never left waiting.
    if (!stopped) timer = acct.time.after(60_000, schedule)
  }
  let seen = holder.state.get().changed
  const unsubscribe = holder.state.subscribe(() => {
    const changed = holder.state.get().changed
    if (changed !== seen) {
      seen = changed
      schedule()
    }
  })
  schedule()
  return () => {
    stopped = true
    timer?.()
    unsubscribe()
  }
}
