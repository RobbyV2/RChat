'use client'
import { useMemo } from 'react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { conversations, pinnedContacts } from '../../lib/p2p/conversations'
import type { Contact } from '../../lib/p2p/contacts'
import { dmRoomId } from '../../lib/p2p/dm'
import { P2pDm } from '../../lib/place/place'
import { ConversationRow } from '../conversation_row'
import { dragScope, useDrag } from '../drag'
import { Stack, Surface } from '../layout'
import { DmListSkeleton } from '../skeletons'
import { UnreadEdges } from '../unread_edges'

export function PeerConversationList({
  open,
  where,
  select,
  edges = true,
}: {
  open: string | null
  where: 'dms' | 'home'
  select?: () => void
  edges?: boolean
}) {
  const app = useP2pApp()!
  const contacts = useP2p(s => s.contacts)
  const me = useP2p(s => s.me)
  const rooms = useP2p(s => s.rooms)
  const pins = useP2p(s => s.layout.peerPinned)
  const loading = useP2p(s => s.loading)
  const group = 'peer-dms:' + app.owner.renderKey + ':' + app.localId
  const dragging = useDrag(s => s.group === group)
  const pinned = useMemo(() => pinnedContacts(contacts, me, pins ?? []), [contacts, me, pins])
  const recent = useMemo(() => {
    const have = new Set(pinned)
    return conversations(contacts, ik => (me ? (rooms[dmRoomId(me, ik)]?.lastTs ?? 0) : 0)).filter(
      c => !have.has(c)
    )
  }, [contacts, me, rooms, pinned])
  const row = (c: Contact) =>
    me && (
      <ConversationRow
        key={c.ik}
        place={P2pDm.open(app, dmRoomId(me, c.ik))}
        look="card"
        active={open === c.ik}
        where={where}
        drag={{
          group,
          key: c.ik,
          onDrop: ({ zone, index }) => app.p2pRail.pinConversation(c.ik, zone === 'pinned', index),
        }}
      />
    )
  return (
    <UnreadEdges enabled={edges} fill={where === 'home'}>
      <div
        ref={dragScope}
        data-contained-drop=""
        onClickCapture={select}
        className="min-h-0 overflow-y-auto"
      >
        {loading && !recent.length && !pinned.length && (
          <DmListSkeleton seed={app.localId} label="Loading contacts" />
        )}
        {(pinned.length > 0 || dragging) && (
          <Surface
            data-drop-zone="pinned"
            data-drop-label="Pin"
            pad="sm"
            tone="plain"
            radius="none"
          >
            <span className="text-xs font-medium text-on-surface-variant">
              {pinned.length ? 'Pinned' : 'Drop here to pin'}
            </span>
            <Stack as="ul" gap="none">
              {pinned.map(row)}
            </Stack>
          </Surface>
        )}
        <Surface
          as="ul"
          data-drop-zone="recent"
          data-drop-label="Unpin"
          data-drop-sorted=""
          pad="sm"
          tone="plain"
          radius="none"
        >
          {recent.map(row)}
        </Surface>
      </div>
    </UnreadEdges>
  )
}
