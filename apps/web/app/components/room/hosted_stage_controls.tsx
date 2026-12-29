'use client'

import { useEffect, useState } from 'react'
import type { RoomStatus } from '../../lib/api/gen'
import { useStore } from '../../lib/client/react'
import { isGuestName } from '../../lib/guest_voice'
import {
  controlsVisible,
  hostedCommand,
  nextSpotlight,
  roomStatus,
  type KeepOut,
  type MuteSpan,
  type StageCommand,
} from '../../lib/place/hosted_controls'
import type { HostedServer } from '../../lib/place/place'
import { errorText } from '../../lib/slices/ctx'
import { Button, CheckRow, Select, TextField } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Dialog, Masked } from '../ui'

type Act = (command: StageCommand) => void
type PanelProps = {
  room: RoomStatus
  me: string
  owner: string | null
  users: readonly string[]
  sharing: (username: string) => boolean
  busy: boolean
  act: Act
}

export function StagePanel({ room, me, owner, users, sharing, busy, act }: PanelProps) {
  const [topic, setTopic] = useState(room.topic ?? '')
  const [everyone, setEveryone] = useState(false)
  const [span, setSpan] = useState<MuteSpan>('empty')
  const [minutes, setMinutes] = useState<KeepOut>(null)
  const [query, setQuery] = useState('')
  const [limit, setLimit] = useState(50)
  const names = [
    ...new Set([
      ...room.hands,
      ...room.speakers,
      ...room.invited,
      ...users,
      ...room.muted.map(member => member.username),
    ]),
  ].filter(user => !isGuestName(user) && user.toLowerCase().includes(query.trim().toLowerCase()))
  const valid = !!topic.trim() && [...topic.trim()].length <= 120 && !/\p{Cc}/u.test(topic.trim())
  if (!room.can_manage) return null
  return (
    <Stack gap="md">
      <TextField label="Stage topic" value={topic} onChange={e => setTopic(e.target.value)} />
      {!room.live && room.can_announce && (
        <CheckRow
          label="Announce this stage to everyone"
          line="Sends one @everyone notification in this room."
          checked={everyone}
          onChange={setEveryone}
          disabled={busy}
        />
      )}
      <Row gap="xs" wrap>
        <Button
          variant="filled"
          disabled={busy || !valid || (room.live && room.topic === topic.trim())}
          onClick={() => act({ action: 'start', topic, everyone: !room.live && everyone })}
        >
          {room.live ? 'Change topic' : 'Start stage'}
        </Button>
        {room.live && (
          <Button variant="danger" disabled={busy} onClick={() => act({ action: 'end' })}>
            End stage
          </Button>
        )}
        {room.hands.length > 0 && (
          <Button disabled={busy} onClick={() => act({ action: 'lower' })}>
            Lower every hand ({room.hands.length})
          </Button>
        )}
        {room.spotlight.length > 0 && (
          <Button disabled={busy} onClick={() => act({ action: 'spotlight', users: [] })}>
            Clear spotlight
          </Button>
        )}
      </Row>
      <Select
        label="Mute duration"
        value={span}
        onChange={e => setSpan(e.target.value as MuteSpan)}
      >
        <option value="empty">Until the room empties</option>
        <option value="hour">1 hour</option>
        <option value="day">1 day</option>
      </Select>
      <Select
        label="After disconnecting"
        value={minutes ?? 0}
        onChange={e => setMinutes((Number(e.target.value) || null) as KeepOut)}
      >
        <option value={0}>Allow immediate rejoin</option>
        <option value={5}>Keep out for 5 minutes</option>
        <option value={15}>Keep out for 15 minutes</option>
        <option value={60}>Keep out for 1 hour</option>
        <option value={1440}>Keep out for 1 day</option>
      </Select>
      <TextField
        label="Find a member"
        value={query}
        onChange={e => {
          setQuery(e.target.value)
          setLimit(50)
        }}
      />
      {names.slice(0, limit).map(username => {
        const here = users.includes(username)
        const speaker = room.speakers.includes(username)
        const hand = room.hands.includes(username)
        const invitation = room.invited.includes(username)
        const mute = room.muted.find(m => m.username === username)
        const other = username !== me
        const may = other && username !== owner
        return (
          <Surface key={username} tone="base" pad="sm" gap="xs">
            <Row gap="xs" wrap>
              <Covered what="channel" look="font-medium wrap-anywhere">
                <Masked text={username} />
              </Covered>
              {!other && <span className="text-xs">You</span>}
              {speaker && <span className="text-xs">On stage</span>}
              {hand && <span className="text-xs">Hand raised</span>}
              {invitation && <span className="text-xs">Invited</span>}
              {!here && <span className="text-xs">Away</span>}
              {mute && (
                <span className="text-xs">
                  {mute.until
                    ? 'Muted until ' + new Date(mute.until * 1000).toLocaleString()
                    : 'Muted until the room empties'}
                </span>
              )}
            </Row>
            <Row gap="xs" wrap look="empty:hidden">
              {here && room.live && !speaker && (
                <>
                  {other && !invitation && (
                    <Button disabled={busy} onClick={() => act({ action: 'invite', username })}>
                      Invite to speak
                    </Button>
                  )}
                  <Button disabled={busy} onClick={() => act({ action: 'move_up', username })}>
                    {other ? 'Move to stage' : 'Join the stage'}
                  </Button>
                </>
              )}
              {(speaker || invitation) && (!other || may) && (
                <Button disabled={busy} onClick={() => act({ action: 'move_down', username })}>
                  {invitation ? 'Cancel invite' : other ? 'Move to audience' : 'Step down'}
                </Button>
              )}
              {hand && (
                <Button disabled={busy} onClick={() => act({ action: 'lower', username })}>
                  Lower hand
                </Button>
              )}
              {speaker &&
                [username, ...(sharing(username) ? [username + ':screen'] : [])].map(key => {
                  const spotlight = nextSpotlight(room.spotlight, key)
                  return (
                    <Button
                      key={key}
                      disabled={busy || spotlight.length > 4}
                      onClick={() => act({ action: 'spotlight', users: spotlight })}
                    >
                      {room.spotlight.includes(key) ? 'Remove spotlight' : 'Spotlight'}
                      {key !== username && ' share'}
                    </Button>
                  )
                })}
              {may && (here || mute) && (
                <Button
                  disabled={busy}
                  onClick={() =>
                    act(mute ? { action: 'unmute', username } : { action: 'mute', username, span })
                  }
                >
                  {mute ? 'Unmute' : 'Mute'}
                </Button>
              )}
              {may && here && (
                <Button
                  variant="danger"
                  disabled={busy}
                  onClick={() => act({ action: 'disconnect', username, minutes })}
                >
                  Disconnect
                </Button>
              )}
            </Row>
          </Surface>
        )
      })}
      {names.length > limit && <Button onClick={() => setLimit(limit + 50)}>Show more</Button>}
    </Stack>
  )
}

export function HostedStageBar({
  place,
  channel,
  users,
  shares,
}: {
  place: HostedServer
  channel: string
  users: readonly string[]
  shares: readonly string[]
}) {
  const id = Number(channel)
  const { account, server } = place
  const me = useStore(s => s.me?.username)
  const detail = useStore(s => s.servers[server])
  const stage = useStore(s => s.voiceStage[id])
  const [room, setRoom] = useState<RoomStatus | null>(null)
  const [open, setOpen] = useState(false)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [revision, refresh] = useState(0)
  const session = account.lifetime.sessionMark()
  useEffect(() => {
    if (!me || !controlsVisible(place, id)) return
    let cancelled = false
    roomStatus(place, id).then(
      next => {
        if (cancelled || session.aborted) return
        setRoom(next)
        if (!next.can_manage) setOpen(false)
      },
      () => {
        if (!cancelled) setRoom(null)
      }
    )
    return () => {
      cancelled = true
    }
  }, [place, id, stage, me, session, detail?.my_perms, detail?.my_role_ids, revision])
  if (!room || !me || !controlsVisible(place, id)) return null
  const send = async (command: StageCommand) => {
    if (busy || session.aborted) return
    setBusy(true)
    setError('')
    try {
      await hostedCommand(place, room, command)
      refresh(n => n + 1)
    } catch (e) {
      if (!session.aborted) setError(errorText(e))
    } finally {
      if (!session.aborted) setBusy(false)
    }
  }
  const act: Act = command => {
    const disconnect = command.action === 'disconnect'
    if (disconnect || (command.action === 'move_up' && command.username !== me)) {
      account.store.getState().askConfirm({
        title: disconnect ? 'Disconnect this member?' : 'Move to stage?',
        bodyName: command.username,
        body: disconnect
          ? command.minutes
            ? 'They cannot rejoin for ' + command.minutes + ' minutes.'
            : 'They can rejoin immediately.'
          : 'On older apps their microphone may turn on when moved to the stage.',
        confirm: disconnect ? 'Disconnect' : 'Move to stage',
        action: account.lifetime.inSession(() => void send(command)),
      })
    } else void send(command)
  }
  const muted = room.muted.find(m => m.username === me)
  const speaker = room.speakers.includes(me)
  if (!room.can_manage && !room.live && !muted && !error) return null
  return (
    <Surface tone="plain" pad="xs" inset="bar" gap="xs" place="max-w-full">
      <Row gap="sm" wrap look="empty:hidden">
        {room.live && room.event_id == null && (
          <span role="status" className="text-sm">
            {speaker ? 'You’re on stage' : 'You’re a listener'}
          </span>
        )}
        {muted && (
          <span role="status" className="text-sm">
            {muted.until
              ? 'Muted until ' + new Date(muted.until * 1000).toLocaleString()
              : 'Muted until the room empties'}
          </span>
        )}
        {speaker && (
          <Button disabled={busy} onClick={() => act({ action: 'move_down', username: me })}>
            Step down
          </Button>
        )}
        {room.can_manage && (
          <Button
            onClick={() => {
              refresh(n => n + 1)
              setOpen(true)
            }}
          >
            {room.live ? 'Moderate' : 'Room controls'}
            {room.hands.length > 0 && ' · Hands ' + room.hands.length}
          </Button>
        )}
      </Row>
      {room.invited_by && (
        <Row gap="sm" wrap aria-live="polite">
          <Covered what="channel" look="wrap-anywhere">
            <Masked text={room.invited_by} /> invited you to speak. Your microphone stays off until
            you turn it on.
          </Covered>
          <Button
            variant="filled"
            disabled={busy}
            onClick={() => act({ action: 'answer', by: room.invited_by!, accept: true })}
          >
            Accept
          </Button>
          <Button
            disabled={busy}
            onClick={() => act({ action: 'answer', by: room.invited_by!, accept: false })}
          >
            Decline
          </Button>
        </Row>
      )}
      {!open && error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
      {open && room.can_manage && (
        <Dialog title="Room controls" onClose={() => setOpen(false)} full>
          {error && (
            <p role="alert" className="text-sm text-error">
              {error}
            </p>
          )}
          <StagePanel
            key={room.live ? (room.event_id ?? 'live') : 'open'}
            room={room}
            me={me}
            owner={detail?.creator ?? null}
            users={users}
            sharing={name => shares.includes(name)}
            busy={busy}
            act={act}
          />
        </Dialog>
      )}
    </Surface>
  )
}
