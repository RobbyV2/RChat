import type { AccountSession } from './client/session'

// Return the navigation promise to the notification switcher. It holds the
// source account's history entry while the destination checks room access.
export async function openHostedEventRoom(
  account: AccountSession,
  server: string,
  id: number,
  scheduled = true
) {
  const { store, lifetime, identities } = account
  const session = lifetime.sessionMark()
  const current = () => {
    const s = store.getState()
    return (
      !session.aborted &&
      (!scheduled || !!s.settings.room_events) &&
      !!s.me?.servers.some(v => v.name === server)
    )
  }
  if (!current()) return
  const identity = identities.viewed()
  const peer = identity?.useP2p.getState()
  await store.getState().openChannel(server, id, 'push', undefined, undefined, current)
  const { view } = store.getState()
  // Reopening the same hosted room doesn't change the URL. A P2P view
  // covering it would otherwise remain on screen.
  if (
    current() &&
    view?.kind === 'channel' &&
    view.server === server &&
    view.channelId === id &&
    identity &&
    identities.viewed() === identity &&
    (peer?.server || peer?.home) &&
    peer.server === identity.useP2p.getState().server &&
    peer.home === identity.useP2p.getState().home
  )
    identity.p2p.closeHome()
}
