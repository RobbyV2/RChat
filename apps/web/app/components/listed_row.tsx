'use client'

import { memo, type ComponentProps } from 'react'
import { isSystem } from '../lib/system_messages'
import { CallRow } from './call_row'
import { MessageRow, RemovedRow, SlowHiddenRow, type RowProps } from './message_row'
import { PinNotice } from './pins'
import { Selectable } from './selection'
import { AutomationNotice, SystemNotice } from './system_messages'
import { UnreadDivider } from './unread_banner'

const unreadDivider = <UnreadDivider />

// One row of a message list, whichever place it is in: the line its kind calls for (a pin, a
// join or leave, a call, a message hidden from the reader), else the message.
export const ListedRow = memo(function ListedRow(
  props: RowProps & {
    // Why the message does not show: its author was removed around then, or slow mode hides it.
    hidden?: 'removed' | 'slow'
    // The pinned message's key in the place, on a pin's line; null once it is gone.
    pinned?: string | null
  }
) {
  const {
    m,
    event,
    divider,
    on,
    hidden,
    pinned = null,
    local = false,
    canReact,
    canUnreact,
  } = props
  if (hidden === 'removed') return <RemovedRow m={m} divider={divider} />
  if (hidden === 'slow') return <SlowHiddenRow m={m} divider={divider} />
  const mark = divider && unreadDivider
  const line = { m, event, divider: mark, canReact, canUnreact }
  if (m.kind === 'pin') return <PinNotice {...line} target={pinned} onMenu={on.menu} />
  if (isSystem(m)) return <SystemNotice {...line} onMenu={local ? undefined : on.menu} />
  if (m.kind === 'automation') return <AutomationNotice m={m} divider={mark} />
  if (m.kind === 'call') return <CallRow {...line} />
  return <MessageRow {...props} />
})

// A row of a conversation's own list, hosted or P2P: selectable, and grouped with its
// neighbours as `place` says (alone without one).
export const ChatRow = memo(function ChatRow({
  scope,
  place,
  ...row
}: Omit<ComponentProps<typeof ListedRow>, 'first' | 'last'> & {
  scope: ComponentProps<typeof Selectable>['scope']
  place: { first: boolean; last: boolean } | undefined
}) {
  return (
    <Selectable m={row.m} scope={scope}>
      <ListedRow {...row} first={place?.first ?? true} last={place?.last ?? true} />
    </Selectable>
  )
})
