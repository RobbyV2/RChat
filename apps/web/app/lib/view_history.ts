import { client } from './client/client'
import type { AccountSession } from './client/session'
import { feedAvailable } from './feed_navigation'
import { canOpenLetters } from './letters/navigation'
import type { RChatState } from './store_types'
import type { HomePage, Nav } from './view'

// Bootstrap starts site settings and account policy independently of URL restoration.
// Show plain Home while waiting, without replacing the address or blocking startup.
export function restoreHomeRoute(
  account: AccountSession,
  page: HomePage,
  nav: 'replace' | 'none',
  clearView: (nav: Nav, destination?: HomePage) => void
) {
  const { store } = account
  const pending = (s: RChatState) =>
    !s.streamer &&
    !s.signedOut &&
    !s.authExpired &&
    (s.policyPending || (page === 'feed' && !s.settingsLoaded))
  const open = (s: RChatState) => {
    if (!(page === 'feed' ? feedAvailable(s) : canOpenLetters(s))) return clearView('replace')
    account.identities.viewed()?.p2p.closeHome()
    clearView(nav, page)
  }
  const state = store.getState()
  if (!pending(state)) return open(state)

  const owner = account.id
  const origin = account.conn.origin
  clearView('none')
  const session = account.lifetime.sessionMark()
  const selection = client.actorSelectionMark()
  const intent = store.navigationMark()
  const path = window.location.pathname
  const stop = () => {
    unsubscribe()
    session.removeEventListener('abort', stop)
  }
  const unsubscribe = store.subscribe(s => {
    if (
      !client.ownsHistoryEntry(account) ||
      client.actorSelectionMark() !== selection ||
      store.navigationMark() !== intent ||
      window.location.pathname !== path ||
      account.conn.origin !== origin ||
      account.id !== owner
    )
      return stop()
    if (pending(s)) return
    stop()
    open(s)
  })
  session.addEventListener('abort', stop, { once: true })
}
