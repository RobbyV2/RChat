'use client'

import { useId, useRef, type ReactNode } from 'react'
import { Hash, MessageSquare, UserPlus, X } from 'lucide-react'
import type { InboxEntry } from '../../lib/inbox'
import { asAccount } from '../../lib/people'
import { useAccount } from '../../lib/client/react'
import { KeyAvatar } from '../p2p/key_avatar'
import { isPeer } from '../../lib/inbox/mailbox'
import { accountLabel, p2pName, personName, roomName, serverCalled } from '../../lib/names'
import { IconButton } from '../controls'
import { Covered } from '../covered'
import { Row, Stack } from '../layout'
import { Name } from '../name'
import { Masked, TopDialog, useOwnServer } from '../ui'

export function InboxDialog({
  title,
  close,
  children,
  actions,
  wide = false,
}: {
  title: string
  close(): void
  children: ReactNode
  actions?: ReactNode
  wide?: boolean
}) {
  const id = useId()
  const focus = useRef<HTMLHeadingElement>(null)
  return (
    <TopDialog labelledBy={id} onCancel={close} initialFocus={focus} wide={wide} actions={actions}>
      <Stack gap="lg" place="min-w-0">
        <Row gap="sm" justify="between">
          <h2 id={id} ref={focus} tabIndex={-1} className="text-lg font-medium">
            {title}
          </h2>
          <IconButton icon={X} label="Close" onClick={close} />
        </Row>
        {children}
      </Stack>
    </TopDialog>
  )
}

export function Hint({ children }: { children: ReactNode }) {
  return <p className="text-sm break-words text-on-surface-variant">{children}</p>
}

export function SaveError() {
  return (
    <p role="alert" className="text-sm text-error">
      Couldn’t save inbox changes. Review recent edits and check device storage.
    </p>
  )
}

export function LocalText({ children }: { children: ReactNode }) {
  return (
    <Covered what="value" look="break-words">
      {children}
    </Covered>
  )
}

// Parked identities can have different pictures, contact names and picture permissions.
// Draw an identicon without consulting the foreground identity for a contact picture.
export function PeerMark({ actor, size = 24 }: { actor: InboxEntry['actor']; size?: number }) {
  return (
    <KeyAvatar person={asAccount({ ...actor, avatar_pic: null }, 'notice')} size={size} covered />
  )
}

export function Sender({ entry }: { entry: Pick<InboxEntry, 'adapter' | 'actor'> }) {
  return isPeer(entry) ? (
    <Row as="span" gap="xs" place="min-w-0">
      <PeerMark actor={entry.actor} />
      <Name of={p2pName(entry.actor.display_name)} fit look="truncate" />
    </Row>
  ) : (
    <Name
      of={personName(asAccount(entry.actor, 'notice'))}
      withUsername
      fit="line"
      look="truncate"
    />
  )
}

export function SenderOption({ entry }: { entry: InboxEntry }) {
  const identity = useAccount().inbox.adapterOf(entry.adapter)?.identityLabel?.()
  return (
    <Row as="span" gap="xs" wrap>
      <Sender entry={entry} />
      {identity && (
        <span className="text-xs text-on-surface-variant">
          P2P · <Identity peer label={identity} />
        </span>
      )}
    </Row>
  )
}

export function Identity({ peer, label }: { peer: boolean; label: string }) {
  return <Name of={peer ? p2pName(label, true) : accountLabel(label)} look="truncate" />
}

export function Place({ entry }: { entry: Pick<InboxEntry, 'adapter' | 'where' | 'inThread'> }) {
  const w = entry.where
  const peer = isPeer(entry)
  const own = useOwnServer(!peer && w.kind === 'channel' ? w.server : null)
  if (w.kind === 'friends')
    return (
      <Row as="span" gap="2xs">
        <UserPlus size={12} aria-hidden />
        Friends
      </Row>
    )
  if (w.kind !== 'channel')
    return (
      <Row as="span" gap="2xs">
        <MessageSquare size={12} aria-hidden />
        <span className="truncate">
          {w.kind === 'other' ? w.label : 'Direct message'}
          {entry.inThread && ' (thread)'}
        </span>
      </Row>
    )
  return (
    <Row as="span" gap="2xs" place="min-w-0">
      <Hash size={12} className="shrink-0" aria-hidden />
      <Covered what="channel" look="truncate">
        <Masked text={w.channel} own={own} />
        {w.thread && ' (thread)'}
      </Covered>
      <span aria-hidden>·</span>
      <Name of={peer ? roomName(w.serverName) : serverCalled(w.serverName, own)} look="truncate" />
    </Row>
  )
}
