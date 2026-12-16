'use client'

import { DmStreak } from './fx/fun_moments'
import { useSyncExternalStore } from 'react'
import { client } from '../lib/client/client'
import { identityPerson } from '../lib/people'
import { conversation as conversationFeature, type Conversation } from '../lib/place/conversation'
import { featureAt, isUnsupported } from '../lib/place/feature'
import type { HostedDm, P2pDm } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { longPress } from './context_menu'
import { CardButton, SideRow } from './controls'
import type { DragSpec } from './drag'
import { useDrawerClose } from './drawer'
import { Row, Surface } from './layout'
import { Name } from './name'
import { MutedIcon } from './notify_menu'
import { KeyAvatar } from './p2p/key_avatar'
import { AccountChip, ContactShield, PresenceDot, presenceText, useHasChip } from './p2p/p2p_badge'
import { PingBadge } from './ping_badge'
import { ChannelEnd, RowTyping } from './typing_indicator'
import { UserAvatar } from './user_avatar'
import { unreadTarget } from '../lib/unread_edges'

export type ConversationPlace = HostedDm | P2pDm

// Whether `ik` is an identity of an account on this device.
const useYours = (ik: string | null) =>
  useSyncExternalStore(
    client.book.subscribe,
    () =>
      ik !== null &&
      client.book
        .getState()
        .instances.some(i => i.accounts.some(a => a.identities.some(peer => peer.ik === ik))),
    () => false
  )

function Face({ c, size }: { c: Conversation; size?: number }) {
  const s = useLive(c.state)
  if (s.face.kind === 'account') return <UserAvatar person={s.face.user} size={size ?? 28} />
  return (
    <span className="relative shrink-0">
      <KeyAvatar person={identityPerson(s.face.ik, 'contact')} size={size} />
      {s.contact && <PresenceDot presence={s.contact.presence} />}
    </span>
  )
}

// A conversation as a line of the DM list beside the instance's servers.
function Line({
  c,
  place,
  active,
  drag,
  where,
  data,
}: {
  c: Conversation
  place: ConversationPlace
  active: boolean
  drag?: DragSpec
  where: 'dms' | 'home'
  data?: Record<`data-${string}`, string>
}) {
  const s = useLive(c.state)
  return (
    <SideRow
      {...data}
      data-unread-target={unreadTarget(s.unread, !!s.mentioned, s.muted)}
      onClick={() => c.open(where)}
      {...longPress((x, y) => c.menu(x, y), drag)}
      current={active}
      dim={s.muted}
    >
      <Face c={c} />
      <Name of={s.name} withUsername={s.withUsername} look="truncate" />
      {!s.self && <DmStreak place={place} />}
      {s.scope && <MutedIcon scope={s.scope} />}
      {s.self ? (
        <>
          <Surface
            as="span"
            pad="sm"
            inset="chip"
            tone="secondary"
            radius="full"
            text="xs"
            place="ml-auto shrink-0"
          >
            you
          </Surface>
          <PingBadge count={s.pings} />
        </>
      ) : s.typers.length ? (
        <ChannelEnd typers={s.typers} pings={s.pings} unread={s.unread} />
      ) : (
        <>
          {s.unread && !s.pings && (
            <span title="Unread" aria-hidden className="h-2 w-2 shrink-0 rounded-full bg-error" />
          )}
          <PingBadge count={s.pings} className="ml-auto" />
        </>
      )}
    </SideRow>
  )
}

// A conversation as a card with a second line: who they are to you, and how they are reached.
function Card({
  c,
  active,
  where,
  drag,
}: {
  c: Conversation
  active: boolean
  where: 'dms' | 'home'
  drag?: DragSpec
}) {
  const s = useLive(c.state)
  const contact = s.contact
  const chip = useHasChip(contact?.ik ?? '')
  const yours = useYours(contact?.ik ?? null)
  const closeDrawer = useDrawerClose()
  const line = !contact
    ? null
    : contact.shield === 'warning'
      ? 'New key: verify before you trust it'
      : contact.state === 'outgoing'
        ? 'Request sent'
        : contact.state === 'blocked'
          ? 'Blocked'
          : presenceText(contact.presence)
  return (
    <li>
      <CardButton
        data-unread-target={unreadTarget(s.unread, !!s.mentioned, s.muted)}
        data-contact={contact?.ik}
        data-unread={s.unread ? '' : undefined}
        onClick={() => {
          closeDrawer()
          c.open(where)
        }}
        {...longPress((x, y) => c.menu(x, y), drag)}
        pad={where === 'dms' ? 'sm' : 'md'}
        current={active}
        place="w-full"
      >
        <Face c={c} size={where === 'dms' ? 28 : undefined} />
        <span className="min-w-0 flex-1">
          <Row as="span" gap="xs">
            <Name
              of={s.name}
              withUsername={s.withUsername}
              place={chip ? 'max-w-3/5 shrink-0' : undefined}
              look={
                s.unread || s.pings
                  ? 'truncate text-sm font-bold text-on-surface'
                  : 'truncate text-sm font-medium'
              }
            />
            {yours && <span className="text-xs text-on-surface-variant">yours</span>}
            {contact && <ContactShield kind={contact.shield} size={14} />}
            {contact && <AccountChip ik={contact.ik} />}
            {s.scope && <MutedIcon scope={s.scope} size={12} className="text-on-surface-variant" />}
          </Row>
          {(line || contact?.notice) && (
            <span className="block truncate text-xs text-on-surface-variant">
              {contact?.notice && contact.shield !== 'warning' ? (
                <>
                  <Name of={s.name} /> {contact.notice}
                </>
              ) : (
                line
              )}
            </span>
          )}
        </span>
        {s.typers.length > 0 && <RowTyping names={[...s.typers]} p2p={!!contact} />}
        <PingBadge count={s.pings} />
        {!s.pings && s.unread && !s.typers.length && (
          <span
            aria-label="Unread"
            role="img"
            className="h-2 w-2 shrink-0 rounded-full bg-on-surface"
          />
        )}
      </CardButton>
    </li>
  )
}

// One conversation of a DM list, hosted or P2P: as a line of the sidebar, or as a card.
export function ConversationRow({
  place,
  look,
  active = false,
  where = 'dms',
  drag,
  data,
}: {
  place: ConversationPlace
  look: 'line' | 'card'
  active?: boolean
  where?: 'dms' | 'home'
  drag?: DragSpec
  // Attributes the line carries (the hosted list's `data-dm`).
  data?: Record<`data-${string}`, string>
}) {
  const here = featureAt(conversationFeature, place)
  if (isUnsupported(here)) return null
  return look === 'line' ? (
    <Line c={here} place={place} active={active} drag={drag} where={where} data={data} />
  ) : (
    <Card c={here} active={active} where={where} drag={drag} />
  )
}
