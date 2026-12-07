import { dmRoomId } from '../p2p/dm'
import { pinnedContacts } from '../p2p/conversations'
import { dmSections } from '../nav_layout'
import { defineHolderFeature } from './holder'
import { derived, fromStore, type Live } from './live'
import { HostedDm, P2pDm } from './place'

export interface PinnedConversation {
  key: string
  place: HostedDm | P2pDm
  move: (index: number) => void
}

export const pinnedConversations = defineHolderFeature<Live<PinnedConversation[]>>(
  'pinnedConversations',
  {
    hostedAccount: ({ account }) =>
      derived(
        fromStore(
          account.store,
          s => [s.dms, s.layout] as const,
          (a, b) => a[0] === b[0] && a[1] === b[1]
        ),
        ([dms, layout]) =>
          dmSections(dms, layout).pinned.map(dm => ({
            key: String(dm.id),
            place: HostedDm.open(account, dm.id),
            move: index => account.store.getState().placeDm(dm.id, 'pinned', index),
          }))
      ),
    p2pIdentity: ({ app }) =>
      derived(
        fromStore(
          app.useP2p,
          s => [s.enabled && s.me, s.contacts, s.layout.peerPinned] as const,
          (a, b) => a[0] === b[0] && a[1] === b[1] && a[2] === b[2]
        ),
        ([me, contacts, pins]) =>
          me
            ? pinnedContacts(contacts, me, pins ?? []).map(c => ({
                key: c.ik,
                place: P2pDm.open(app, dmRoomId(me, c.ik)),
                move: index => app.p2pRail.pinConversation(c.ik, true, index),
              }))
            : []
      ),
  }
)
