'use client'

import { NewYearTimer } from './fx/fun_moments'
import type { ReactNode } from 'react'
import { Menu } from 'lucide-react'
import { PrivateMark, SlowMark } from './channel_marks'
import { ChannelHeading } from './channel_topic'
import { IconButton } from './controls'
import { HeaderMore } from './header_more'
import { InboxButton } from './inbox'
import { Inset, Row } from './layout'
import { PingBadge, pingLabel } from './ping_badge'
import { PinsButton } from './pins'
import { SelectButton } from './selection'
import StatusClock from './status_clock'
import { ThreadsButton } from './threads'

// The bar on top of a conversation, a channel's or a DM's, hosted or P2P: the phone's menu
// button with its pings, then what the pane puts in it.
export function PaneHeader({
  menuPings,
  onMenu,
  children,
}: {
  menuPings: number
  onMenu: () => void
  children: ReactNode
}) {
  return (
    <Inset
      as="header"
      data-pane-header=""
      row
      pad="lg"
      inset="sides"
      gap="md"
      border="bottom"
      look="vt-title-bar @container min-h-14"
      place="shrink-0"
    >
      <IconButton
        icon={Menu}
        label="Menu"
        tooltip={menuPings ? `Menu, ${pingLabel(menuPings)}` : 'Menu'}
        onClick={onMenu}
        size="lg"
        tone="inherit"
        place="relative md:hidden"
      >
        <PingBadge
          count={menuPings}
          className="absolute -top-1 -right-1.5 border-2 border-surface"
        />
      </IconButton>
      {children}
    </Inset>
  )
}

// The header's buttons for its conversation (`scope`, none in a voice channel): `calls`, the
// clock, select, pins, threads, the inbox, `search`, More for what a narrow header folds away,
// then `after`. Pins and threads are the place's from its provider.
export function PaneActions({
  scope,
  inbox,
  calls,
  search,
  after,
}: {
  scope: string | null
  inbox: boolean
  calls?: ReactNode
  search?: ReactNode
  after?: ReactNode
}) {
  return (
    <Row
      role="group"
      aria-label="Conversation actions"
      data-pane-actions=""
      gap="2xs"
      place="ml-auto max-w-full shrink-0"
    >
      {calls}
      <NewYearTimer />
      <StatusClock timeCls="@max-lg:hidden" />
      {scope && <SelectButton scope={scope} narrowHidden />}
      {scope && <PinsButton narrowHidden />}
      {scope && <ThreadsButton narrowHidden />}
      {inbox && <InboxButton />}
      {search}
      <HeaderMore scope={scope} search={!!search} />
      {after}
    </Row>
  )
}

// A channel's name in its pane's header with its private and slow mode marks, hosted or P2P.
export function ChannelTitle({
  channel,
  fallback,
  own,
  restricted,
  slow,
  peer = false,
}: {
  channel: Parameters<typeof ChannelHeading>[0]['channel']
  fallback?: ReactNode
  own: boolean
  restricted: boolean
  // Seconds of slow mode; 0 without.
  slow: number
  peer?: boolean
}) {
  return (
    <ChannelHeading channel={channel} fallback={fallback} own={own}>
      {restricted && <PrivateMark muted />}
      {slow > 0 && <SlowMark seconds={slow} peer={peer} />}
    </ChannelHeading>
  )
}
