'use client'

import { useMemo, type ReactNode } from 'react'
import { EyeOff, X } from 'lucide-react'
import { roomName, serverName } from '../lib/names'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import { ownsP2pServer } from '../lib/p2p/server/types'
import type { LocalNotice } from '../lib/p2p/server/notices'
import { inChannel, unseenNotices } from '../lib/only_you'
import { useStore } from '../lib/store'
import { Button, IconButton } from './controls'
import { Row, Stack, Surface } from './layout'
import { Name } from './name'

export const ONLY_YOU = 'Only you can see this'
export const DISMISS = 'Dismiss'
export const OPEN = 'Open'
export const NOTICES = 'Notices'

// A reply only you see: what it says, where it came from when that isn't the place it shows,
// and Dismiss; Open when it can take you there.
export function OnlyYouRow({
  text,
  from,
  onDismiss,
  onOpen,
}: {
  text: string
  from?: ReactNode
  onDismiss: () => void
  onOpen?: () => void
}) {
  // A conversation opens at the bottom. Keep the message itself at that edge
  // so a wrapped footer cannot displace the entire reply on a small screen.
  const inline = !from && !onOpen
  return (
    <Surface tone="low" radius="none" pad="lg" inset="bar" role="note" data-only-you>
      <Stack gap="xs">
        <Row gap="sm" text="xs" ink="muted">
          <EyeOff size={14} aria-hidden className="shrink-0" />
          <span className="min-w-0 wrap-anywhere">{ONLY_YOU}</span>
          {inline && <IconButton icon={X} label={DISMISS} onClick={onDismiss} place="ml-auto" />}
          {from && <span aria-hidden>·</span>}
          {from}
        </Row>
        <Row gap="md" justify="between" wrap>
          <span className="min-w-0 grow basis-36 text-sm wrap-anywhere whitespace-pre-wrap">
            {text}
          </span>
          {!inline && (
            <Row gap="xs" wrap place="ml-auto max-w-full">
              {onOpen && <Button onClick={onOpen}>{OPEN}</Button>}
              <Button onClick={onDismiss}>{DISMISS}</Button>
            </Row>
          )}
        </Row>
      </Stack>
    </Surface>
  )
}

// The unseen replies only you see at the end of channel `channelId`.
export function ChannelOnlyYou({ channelId }: { channelId: number }) {
  const onlyYou = useStore(s => s.onlyYou)
  const dismiss = useStore(s => s.dismissNotices)
  const rows = useMemo(() => inChannel(onlyYou, channelId), [onlyYou, channelId])
  if (!rows.length) return null
  return (
    <>
      {rows.map(n => (
        <OnlyYouRow key={n.id} text={n.text} onDismiss={() => void dismiss([n.id])} />
      ))}
    </>
  )
}

const NO_PEER: Readonly<Record<string, readonly LocalNotice[]>> = {}

// The inbox's notices: every unseen reply only you see, hosted and from the P2P servers of the
// identity shown, with its server, and Open to go to its channel. `onOpen` runs after going there.
export function InboxNotices({ onOpen }: { onOpen?: () => void }) {
  const onlyYou = useStore(s => s.onlyYou)
  const servers = useStore(s => s.me?.servers)
  const dismiss = useStore(s => s.dismissNotices)
  const openChannel = useStore(s => s.openChannel)
  const identity = useP2pApp()
  const peerKept = useP2p(s => s.onlyYou ?? NO_PEER)
  const rooms = useP2p(s => s.servers)
  const rows = useMemo(() => unseenNotices(onlyYou), [onlyYou])
  const peerRows = useMemo(
    () =>
      Object.entries(peerKept)
        .flatMap(([room, kept]) => kept.map(n => ({ room, n })))
        .sort((a, b) => a.n.at - b.n.at)
        .slice(-20),
    [peerKept]
  )
  if (!rows.length && !peerRows.length) return null
  return (
    <Surface tone="plain" radius="none" border="bottom" pad="md" inset="bar" place="shrink-0">
      <Stack gap="sm" data-inbox-notices>
        <Row gap="sm" text="xs" ink="muted">
          <span>{NOTICES}</span>
        </Row>
        {rows.map(n => {
          const server = servers?.find(s => s.name === n.server)
          const go =
            n.server && n.channel_id !== null && n.channel_id !== undefined
              ? () => {
                  void openChannel(n.server as string, n.channel_id as number)
                  onOpen?.()
                }
              : undefined
          return (
            <OnlyYouRow
              key={n.id}
              text={n.text}
              from={server ? <Name of={serverName(server)} look="truncate" /> : undefined}
              onDismiss={() => void dismiss([n.id])}
              onOpen={go}
            />
          )
        })}
        {identity &&
          peerRows.map(({ room, n }) => {
            const v = rooms[room]
            const own = !!v && ownsP2pServer(v, identity.useP2p.getState().me)
            return (
              <OnlyYouRow
                key={`${room}/${n.id}`}
                text={n.text}
                from={v ? <Name of={roomName(v.name, own)} look="truncate" /> : undefined}
                onDismiss={() => identity.p2pServer.dismissOnlyYou(room, n.id)}
                onOpen={
                  v
                    ? () => {
                        void identity.p2pServer.open(room, n.channel)
                        onOpen?.()
                      }
                    : undefined
                }
              />
            )
          })}
      </Stack>
    </Surface>
  )
}
