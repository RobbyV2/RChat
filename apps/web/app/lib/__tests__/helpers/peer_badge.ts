import type { P2pApp } from '../../p2p/app/runtime'
import { listedStore } from '../../p2p/inbox_source'

// A loaded conversation and the matching unread pings in this identity's local inbox.
export function peerBadge(app: P2pApp, count: number) {
  const loaded = {}
  const room = {
    id: 'dm',
    peer: 'friend',
    seq: count,
    unread: count,
    pings: count,
    lastTs: 10,
    count,
    bytes: 10,
    full: false,
    fullWhy: undefined,
    peerFull: false,
    gap: false,
  }
  app.useP2p.setState({ enabled: true, rooms: { dm: room }, countsLoaded: loaded })
  listedStore(app).setState({ by: new Map([['dm', count]]), loaded })
}
