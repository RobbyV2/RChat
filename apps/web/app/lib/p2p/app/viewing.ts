import { channelTarget, viewingKey } from '../../viewing'
import type { ChannelView } from '../server/types'
import type { P2pState } from './store'
import type { IdentityScope } from './scope'

export function createViewingPart(scope: IdentityScope) {
  const listedChannelTarget = (account: string | null, room: string, ch: ChannelView) => {
    const conn = scope.owner.conn
    const target = channelTarget(account, 'p2p', room, ch, conn)
    if (scope.localId !== 'main')
      target.key = viewingKey(account, ['p2p', scope.localId, room, ch.id], conn)
    return target
  }
  const peerTarget = (s: P2pState, room: string, id: string) => {
    const ch = s.servers[room]?.channels.find(c => c.id === id)
    return ch && listedChannelTarget(s.account, room, ch)
  }

  const peerVisible = (s: P2pState, room: string, id: string) => {
    const target = peerTarget(s, room, id)
    return !!target && !!scope.owner.viewing.canView(target)
  }
  return { peerTarget, peerVisible, listedChannelTarget }
}
