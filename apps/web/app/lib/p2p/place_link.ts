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
  if (!current() || !peerPlaceLabel(app.useP2p.getState(), { ...target, event: null }, null))
    return false
  const held = target.event ? await app.locateEvent(target.event) : null
  const state = app.useP2p.getState()
  if (!current() || !peerPlaceLabel(state, target, held)) return false
  if (target.event) await app.p2pOpenAt(target.room, target.ch, target.event)
  else if (state.rooms[target.room]) await app.p2pDm.openDm(state.rooms[target.room].peer)
  else return app.p2pServer.open(target.room, target.ch, current)
  return true
}
