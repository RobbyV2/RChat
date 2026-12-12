'use client'

import { useId, useRef, type ReactNode } from 'react'
import { Hash, MessageSquare, UserPlus, X } from 'lucide-react'
import type { InboxEntry } from '../../lib/inbox'
import { isPeer } from '../../lib/inbox/mailbox'
import { accountLabel, p2pName, personName, roomName, serverCalled } from '../../lib/names'
import { IconButton } from '../controls'
import { Covered } from '../covered'
import { Row, Stack } from '../layout'
import { Name } from '../name'
import { Masked, TopDialog, useOwnServer } from '../ui'

export function InboxDialog({ title, close, children, wide = false }: {
  title: string
  close(): void
  children: ReactNode
  wide?: boolean
}) {
  const id = useId()
  const focus = useRef<HTMLHeadingElement>(null)
  return (
    <TopDialog labelledBy={id} onCancel={close} initialFocus={focus} wide={wide}>
      <Stack gap="lg" place="min-w-0">
        <Row gap="sm" justify="between">
          <h2 id={id} ref={focus} tabIndex={-1} className="text-lg font-medium">{title}</h2>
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
  return <p role="alert" className="text-sm text-error">Couldn’t save inbox changes. Check device storage or shorten your rules.</p>
}

export function LocalText({ children }: { children: ReactNode }) {
  return <Covered what="value" look="break-words">{children}</Covered>
}

export function Sender({ entry }: { entry: Pick<InboxEntry, 'adapter' | 'actor'> }) {
  return isPeer(entry)
    ? <Name of={p2pName(entry.actor.display_name)} look="truncate" />
    : <Name of={personName(entry.actor)} withUsername look="truncate" />
}

export function Identity({ peer, label }: { peer: boolean; label: string }) {
  return <Name of={peer ? p2pName(label, true) : accountLabel(label)} look="truncate" />
}

export function Place({ entry }: { entry: Pick<InboxEntry, 'adapter' | 'where' | 'inThread'> }) {
  const w = entry.where
  const peer = isPeer(entry)
  const own = useOwnServer(!peer && w.kind === 'channel' ? w.server : null)
  if (w.kind === 'friends') return (
    <Row as="span" gap="2xs">
      <UserPlus size={12} aria-hidden />
      Friends
    </Row>
  )
  if (w.kind !== 'channel') return (
    <Row as="span" gap="2xs">
      <MessageSquare size={12} aria-hidden />
      <span className="truncate">
        {w.kind === 'other' ? w.label : 'Direct message'}{entry.inThread && ' (thread)'}
      </span>
    </Row>
  )
  return (
    <Row as="span" gap="2xs" place="min-w-0">
      <Hash size={12} className="shrink-0" aria-hidden />
      <Covered what="channel" look="truncate">
        <Masked text={w.channel} own={own} />{w.thread && ' (thread)'}
      </Covered>
      <span aria-hidden>·</span>
      <Name of={peer ? roomName(w.serverName) : serverCalled(w.serverName, own)} look="truncate" />
    </Row>
  )
}
