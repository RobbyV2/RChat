'use client'
import { p2pName, personCalled } from '../lib/names'
import { Name, useNameLabels } from './name'

import { memo } from 'react'
import { useShallow } from 'zustand/react/shallow'
import { look, plays } from '../lib/motion/play'
import { useStore } from '../lib/store'
import { rowTypers } from '../lib/typing_rows'
import { typingParts, typingTitle } from '../lib/typing'
import { useCountdown } from '../lib/countdown'
import { SlowNotice } from './slow_notice'
import { useLoaded, useServerLooks } from '../lib/place/use_looks'
import { PingBadge } from './ping_badge'
import type { ComposerList } from '../lib/place/composer'
import { useLive } from '../lib/place/react'
import { useCompose } from '../lib/place/use_composer'
import { Inset, Row } from './layout'
import type { ShownPerson } from '../lib/people'
import type { ChannelTyping } from '../lib/display'
import type { ChannelTyper } from '../lib/place/channels'
import { AvatarStack } from './controls'
import { UserAvatar } from './user_avatar'
import { KeyAvatar } from './p2p/key_avatar'

const DOTS = [0, 1, 2]

// Three dots that bounce while animations play and stand still otherwise.
function Dots() {
  return (
    <Row as="span" gap="3xs" place="shrink-0" aria-hidden {...look('typing.channel')}>
      {DOTS.map(d => (
        <span key={d} className="size-1 rounded-full bg-current" />
      ))}
    </Row>
  )
}

// The dots or pictures of people typing in a channel or DM row, with one accessible name.
export const RowTyping = memo(function RowTyping({
  names,
  p2p = false,
  pictures,
}: {
  names: readonly string[]
  // The names are P2P contacts'.
  p2p?: boolean
  pictures?: readonly ShownPerson[]
}) {
  const say = useNameLabels()
  const title = typingTitle(
    names.map(n => say(p2p ? p2pName(n) : personCalled(n))),
    say.hiding
  )
  if (pictures?.length)
    return (
      <AvatarStack
        people={pictures}
        keyOf={person => person.username}
        label={title}
        picture={person =>
          p2p ? <KeyAvatar person={person} size={20} /> : <UserAvatar person={person} size={20} />
        }
      />
    )
  return (
    <span
      role="img"
      aria-label={title}
      title={title}
      data-typing-dots
      className="flex shrink-0 items-center"
    >
      <Dots />
    </span>
  )
})

// The right end of a channel row: typing dots in place of the unread dot (and before a ping
// count), else the ping count or the unread dot.
export function ChannelEnd({
  typers,
  pings,
  unread,
  pictures,
  peer = false,
}: {
  typers: readonly string[]
  pings: number
  unread: boolean
  pictures?: readonly ShownPerson[]
  peer?: boolean
}) {
  if (typers.length)
    return (
      <Row as="span" gap="xs" place="ml-auto shrink-0">
        <RowTyping names={typers} p2p={peer} pictures={pictures} />
        <PingBadge count={pings} />
      </Row>
    )
  if (pings > 0) return <PingBadge count={pings} className="ml-auto" />
  return unread ? (
    <span title="Unread" aria-hidden className="ml-auto h-2 w-2 shrink-0 rounded-full bg-error" />
  ) : null
}

export function ChannelRowEnd({
  typers,
  mode,
  peer,
  pings,
  unread,
}: {
  typers: readonly ChannelTyper[]
  mode: ChannelTyping
  peer: boolean
  pings: number
  unread: boolean
}) {
  const names = mode === 'off' ? [] : typers.map(t => t.name)
  const pictures =
    mode === 'avatars' && typers.every(t => t.person !== null)
      ? typers.flatMap(t => t.person ?? [])
      : undefined
  return <ChannelEnd typers={names} pings={pings} unread={unread} peer={peer} pictures={pictures} />
}

// Who is typing in any of `scopes` of a hosted `server` (null for DMs), under the names the
// server shows (looking up the ones not loaded yet); nothing while typing indicators are off.
export function useHostedTypers(scopes: readonly string[], server: string | null) {
  const names = useStore(useShallow(s => rowTypers(s, scopes, server).names))
  const ask = useStore(useShallow(s => rowTypers(s, scopes, server).ask))
  useLoaded(useServerLooks(server), ask)
  return names
}

// The status row keeps its height as people begin typing and a channel's cooldown expires.
export function ComposerStatus({ list = 'main' }: { list?: ComposerList }) {
  const compose = useCompose(list)
  const { names, pictures, ask, server } = useLive(compose.typers)
  const { peer, slowSeconds, slowExempt, slowUntil } = useLive(compose.state)
  const remaining = useCountdown(slowExempt ? 0 : slowUntil)
  useLoaded(useServerLooks(server), ask)
  const say = useNameLabels()
  const title = typingTitle(
    names.map(n => say(peer ? p2pName(n) : personCalled(n))),
    say.hiding
  )
  const parts = typingParts(names)
  return (
    <Inset
      data-composer-status=""
      row
      pad="lg"
      inset="sides"
      gap="sm"
      text="xs"
      ink="muted"
      look="h-6 leading-4"
    >
      <Row as="span" gap="xs" place="min-w-0 flex-1" data-typing={parts.length ? '' : undefined}>
        {parts.length > 0 && (
          <span aria-hidden ref={plays('typing')}>
            <Dots />
          </span>
        )}
        {pictures.length > 0 && !say.hiding && (
          <span aria-hidden className="shrink-0">
            <AvatarStack
              people={pictures}
              keyOf={person => person.username}
              label={title}
              limit={5}
              picture={person =>
                peer ? (
                  <KeyAvatar person={person} size={16} />
                ) : (
                  <UserAvatar person={person} size={16} />
                )
              }
            />
          </span>
        )}
        <span aria-live="polite" aria-atomic="true" className="min-w-0 truncate">
          {parts.map((p, i) =>
            p.name ? (
              <Name
                key={i}
                of={peer ? p2pName(p.text) : personCalled(p.text)}
                look="font-semibold text-on-surface"
              />
            ) : (
              <span key={i}>{p.text}</span>
            )
          )}
        </span>
      </Row>
      <SlowNotice seconds={slowSeconds} exempt={slowExempt} left={remaining} />
    </Inset>
  )
}
