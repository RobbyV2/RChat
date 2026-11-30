import type { P2pApp } from './app/runtime'
import { time } from '../platform/time'
import { peerPlaceLabel, type PeerLink } from '../place_link_pill'

// P2P navigation never sends the address to the instance. Recheck the viewing identity's held
// event on activation as well as when the label was drawn.
export async function openPeerPlace(app: P2pApp, target: PeerLink, current = () => true) {
  // A cold page may reach its link while this identity is opening its local store.
  const loading = () => {
    const state = app.useP2p.getState()
    return (
      state.loading ||
      (state.enabled && !state.countsLoaded) ||
      state.servers[target.room]?.awaitingAcl === true
    )
  }
  if (loading())
    await new Promise<void>(resolve => {
      const done = () => {
        off()
        stop()
        resolve()
      }
      const off = app.useP2p.subscribe(() => {
        if (!current() || !loading()) done()
      })
      const stop = time().after(5000, done)
    })
  const room = { kind: target.kind, room: target.room, ch: target.ch, event: null }
  if (!current() || !peerPlaceLabel(app.useP2p.getState(), room, null)) return false
  const held = target.event
    ? await app.locateEvent(
        target.event,
        !!target.thread &&
          (!target.ch || app.peerVisible(app.useP2p.getState(), target.room, target.ch))
      )
    : null
  const state = app.useP2p.getState()
  if (!current() || !peerPlaceLabel(state, target, held)) return false
  if (target.event) {
    await app.p2pOpenAt(target.room, target.ch, target.event)
    if (target.thread) {
      const chat = app.useP2p.getState().chat
      if (!current() || chat?.room !== target.room || (chat.ch ?? null) !== target.ch) return false
      await app.p2pThread.open(target.event)
    }
  } else if (state.rooms[target.room]) await app.p2pDm.openDm(state.rooms[target.room].peer)
  else return app.p2pServer.open(target.room, target.ch, current)
  return true
}
