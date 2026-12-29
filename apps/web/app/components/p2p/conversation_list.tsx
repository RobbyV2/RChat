'use client'
import { useMemo, useState } from 'react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { conversationPage, peerConversationRows, pinnedContacts } from '../../lib/p2p/conversations'
import type { Contact } from '../../lib/p2p/contacts'
import { dmRoomId } from '../../lib/p2p/dm'
import { P2pDm } from '../../lib/place/place'
import { ConversationRow } from '../conversation_row'
import { dragScope, useDrag } from '../drag'
import { dmListPrefs, filtersOn, clearDmFilters } from '../../lib/dm_list'
import { badgeOf, mutedOf } from '../../lib/notify'
import { useStore } from '../../lib/store'
import { PAGE } from '../../lib/slices/ctx'
import { DmListControl, useHeldOrder } from '../dm_list_control'
import { Button, LinkButton } from '../controls'
import { Inset, NavigationList, Row, Surface } from '../layout'
import { DmListSkeleton, Held } from '../skeletons'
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
  const layout = useP2p(s => s.layout)
  const notify = useStore(s => s.notifyPrefs)
  const pins = layout.peerPinned
  const prefs = dmListPrefs(layout)
  const [paging, setPaging] = useState({ layout, size: PAGE })
  const [pointer, setPointer] = useState(false)
  const [focus, setFocus] = useState(false)
  const loading = useP2p(s => s.loading)
  const group = 'peer-dms:' + app.owner.renderKey + ':' + app.localId
  const dragging = useDrag(s => s.group === group)
  const pinned = useMemo(() => pinnedContacts(contacts, me, pins ?? []), [contacts, me, pins])
  const ordered = useMemo(
    () =>
      peerConversationRows(contacts, me, rooms, layout, open, (id, summary) => {
        const scope = { kind: 'p2p', room: id } as const
        return (
          (summary.unread > 0 && !mutedOf(notify, scope, app.owner.time.now())) ||
          (summary.pings > 0 && badgeOf(notify, scope))
        )
      }),
    [contacts, me, rooms, layout, open, notify, app]
  )
  const size = paging.layout === layout ? paging.size : PAGE
  const page = conversationPage(
    ordered,
    size,
    ordered.find(row => row.contact.ik === open)
  )
  const byId = new Map(ordered.map(row => [row.id, row.contact]))
  const held = useHeldOrder(
    { ids: page.rows.map(row => row.id), tail: page.tail.map(row => row.id) },
    pointer || focus,
    layout,
    new Set(byId.keys())
  )
  const recent = held.flatMap(id => byId.get(id) ?? [])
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
          onDrop: ({ zone, index }) =>
            zone === 'pinned'
              ? app.p2pRail.pinConversation(c.ik, true, index)
              : app.p2pRail.placeRecent(c.ik, held, index),
        }}
      />
    )
  return (
    <UnreadEdges enabled={edges} fill={where === 'home'}>
      <div
        onPointerEnter={() => setPointer(true)}
        onPointerLeave={() => setPointer(false)}
        onFocus={e => setFocus(e.target.matches(':focus-visible'))}
        onBlur={e => {
          if (!e.currentTarget.contains(e.relatedTarget)) setFocus(false)
        }}
        ref={dragScope}
        data-contained-drop=""
        onClickCapture={select}
        className="min-h-0 overflow-y-auto"
      >
        <Surface pad="sm" tone="plain" radius="none">
          <Row justify="between" gap="sm">
            <span className="min-w-0 text-xs font-medium wrap-anywhere text-on-surface-variant">
              Direct messages
            </span>
            <DmListControl peer={app} prefs={prefs} />
          </Row>
        </Surface>
        {loading && !recent.length && !pinned.length && (
          <Placeholder where={where} seed={app.localId} />
        )}
        {(pinned.length > 0 || dragging) && (
          <Surface
            data-drop-zone="pinned"
            data-drop-label="Pin"
            pad="sm"
            gap="2xs"
            tone="plain"
            radius="none"
          >
            <span className="text-xs font-medium text-on-surface-variant">
              {pinned.length ? 'Pinned' : 'Drop here to pin'}
            </span>
            <NavigationList as="ul">{pinned.map(row)}</NavigationList>
          </Surface>
        )}
        <NavigationList
          as="ul"
          data-drop-zone="recent"
          data-drop-label="Unpin"
          data-drop-sorted={prefs.sort === 'custom' ? undefined : ''}
          pad="sm"
        >
          {recent.map(row)}
        </NavigationList>
        {!loading && !recent.length && filtersOn(prefs) > 0 && (
          <Surface pad="sm" tone="plain" radius="none">
            <Row gap="sm" align="baseline" wrap text="sm" ink="muted">
              <span>No conversations match</span>
              <LinkButton onClick={() => app.p2pRail.setDmList(clearDmFilters(prefs))}>
                Clear filters
              </LinkButton>
            </Row>
          </Surface>
        )}
        {page.more && (
          <Inset pad="sm">
            <Button onClick={() => setPaging({ layout, size: size + PAGE })}>
              Show more conversations
            </Button>
          </Inset>
        )}
      </div>
    </UnreadEdges>
  )
}

function Placeholder({ where, seed }: { where: 'dms' | 'home'; seed: string }) {
  const skeleton = (
    <Surface pad="sm" tone="plain" radius="none">
      <DmListSkeleton seed={seed} rows={where === 'dms' ? 3 : undefined} label="Loading contacts" />
    </Surface>
  )
  return where === 'dms' ? <Held>{skeleton}</Held> : skeleton
}
