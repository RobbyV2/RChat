'use client'

import { useEffect, useState } from 'react'
import { Bell, BellOff, CalendarDays } from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { client } from '../../lib/client/client'
import { ask, ops, sendTo } from '../../lib/asks'
import { useLive, useWatch } from '../../lib/place/react'
import { HostedServer, P2pRoom } from '../../lib/place/place'
import { useNow } from '../../lib/passwords'
import { errorText } from '../../lib/slices/ctx'
import {
  eventStatus,
  featuredEvent,
  relativeStart,
  type ScheduledStage,
} from '../../lib/room_events'
import {
  changeEvent,
  hostedStage,
  openEvents,
  openRoom,
  peerSchedules,
  roomEvents,
  roomName,
  visibleRoom,
  type EventPlace,
} from '../../lib/place/room_events'
import { Button } from '../controls'
import { Masked } from '../ui'
import { Row, Stack, Surface } from '../layout'
import { Covered } from '../covered'
import { EventStage } from './room_event_stage'
import { LiveStageLine } from './live_stage'

type CardProps = { place: EventPlace; event: ScheduledStage }

export function EventTime({ event, now }: { event: ScheduledStage; now: number }) {
  const start = new Date(event.starts_at * 1000)
  return (
    <span className="text-xs text-on-surface-variant">
      <time dateTime={start.toISOString()}>
        {start.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })}
      </time>
      {event.ends_at !== null && (
        <>
          {' '}
          to{' '}
          {new Date(event.ends_at * 1000).toLocaleString(undefined, {
            dateStyle: 'medium',
            timeStyle: 'short',
          })}
        </>
      )}
      {' · '}
      {event.status === 'live' ? 'Live now' : relativeStart(event.starts_at, now)}
      {event.interested !== null && <> · {event.interested} interested</>}
    </span>
  )
}

export function NotifyMe({ place, event }: CardProps) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  if (event.status !== 'scheduled') return null
  const toggle = async () => {
    setBusy(true)
    setError('')
    try {
      await changeEvent(place, event, 'interest')
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Stack gap="xs" align="start">
      <Button
        variant={event.mine ? 'text' : 'tonal'}
        icon={event.mine ? BellOff : Bell}
        busy={busy}
        onClick={() => void toggle()}
      >
        {event.mine ? 'Stop notifying' : 'Notify me'}
      </Button>
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
    </Stack>
  )
}

export function EventTitle({ event }: Pick<CardProps, 'event'>) {
  return (
    <Covered what="channel" look="font-medium break-words">
      <Masked text={event.title} />
    </Covered>
  )
}

type RoomProps = { place: EventPlace; channel: string }

export function RoomEventLine({ place, channel }: RoomProps) {
  const page = useLive(roomEvents(place).state)
  const now = useNow(30000)
  const first = featuredEvent(page, now, channel)
  if (!first)
    return place.kind === 'hostedServer' ? <LiveStageLine place={place} channel={channel} /> : null
  return (
    <>
      {first.status !== 'live' && place.kind === 'hostedServer' && (
        <LiveStageLine place={place} channel={channel} />
      )}
      <Button place="self-start" onClick={() => openEvents(place, channel)} icon={CalendarDays}>
        {first.status === 'live'
          ? 'Live now'
          : first.starts_at <= now
            ? 'Event starting soon'
            : 'Event ' + relativeStart(first.starts_at, now)}
      </Button>
    </>
  )
}

export function RoomEventHeader({ place, channel }: RoomProps) {
  const page = useLive(roomEvents(place).state)
  const now = useNow(15000)
  const first = featuredEvent(page, now, channel)
  if (!first && !page.manageable.includes(channel))
    return place.kind === 'hostedServer' ? <LiveStageLine place={place} channel={channel} /> : null
  return (
    <Surface tone="low" pad="sm" radius="lg" place="shrink-0">
      {first?.status !== 'live' && place.kind === 'hostedServer' && (
        <LiveStageLine place={place} channel={channel} />
      )}
      <Row gap="sm" wrap>
        {first && (
          <>
            <CalendarDays size={18} aria-hidden />
            <Stack gap="2xs" place="min-w-0 flex-1" aria-live="polite">
              <EventTitle event={first} />
              <EventTime event={first} now={now} />
            </Stack>
            <NotifyMe key={first.id} place={place} event={first} />
          </>
        )}
        <Button onClick={() => openEvents(place, channel)}>
          {first ? 'Events' : 'Schedule event'}
        </Button>
      </Row>
      {first?.status === 'live' && place.kind === 'hostedServer' && (
        <EventStage place={place} event={first} />
      )}
    </Surface>
  )
}

type HomeStage = { place: EventPlace; event: ScheduledStage }

export function UpcomingEvents({ only }: { only?: 'hosted' | 'peer' }) {
  const account = useAccount()
  const app = useP2pApp()
  const enabled = useStore(s => only !== 'peer' && !!s.me && !!s.settings.room_events)
  const revision = useStore(s => s.roomEventsRev)
  const connected = useStore(s => s.wsStatus === 'green')
  const servers = useStore(s => s.me?.servers)
  const labels = useStore(s => s.channelLabelEpoch)
  const username = useStore(s => s.me?.username)
  const peerRooms = useP2p(s =>
    only === 'hosted' || !s.enabled || s.reader || s.elsewhere
      ? ''
      : Object.values(s.servers)
          .filter(v => v.me === 'join' && v.channels.some(c => c.kind === 'voice'))
          .map(v => v.id)
          .join(',')
  )
  const peerRows = useWatch(
    () =>
      peerSchedules(app && peerRooms ? peerRooms.split(',').map(id => P2pRoom.open(app, id)) : []),
    [app, peerRooms]
  )
  const session = account.lifetime.sessionMark()
  const [loaded, setLoaded] = useState<{ session: AbortSignal; rows: HomeStage[] } | null>(null)
  const now = useNow(30000)
  const viewing = account.viewing.useViewing(s => s.revision)
  useEffect(() => {
    let cancelled = false
    const load = async () => {
      const rows: HomeStage[] = []
      if (enabled) {
        const events = await sendTo(
          account,
          ask.call(ops.upcoming_events, { signal: session })
        ).catch(() => [])
        if (cancelled || session.aborted) return
        const s = account.store.getState()
        const names = [...new Set(events.map(e => e.server))]
        await s.ensureServers(names).catch(() => {})
        if (cancelled || session.aborted) return
        await Promise.all(names.map(server => s.discoverChannels(server).catch(() => {})))
        if (cancelled || session.aborted) return
        for (const e of events)
          rows.push({ place: HostedServer.open(account, e.server), event: hostedStage(e) })
      }
      if (!cancelled && !session.aborted) setLoaded({ session, rows })
    }
    void load()
    return () => {
      cancelled = true
    }
  }, [account, enabled, username, revision, viewing, session, connected, servers, labels])
  const items = [...(loaded?.session === session ? loaded.rows : []), ...peerRows]
    .filter(
      ({ place, event }) =>
        place.account === account &&
        (place.kind === 'hostedServer' ? enabled : only !== 'hosted' && app === place.app) &&
        visibleRoom(place, event.channel) &&
        ['scheduled', 'live'].includes(eventStatus(event.status, event.starts_at, now))
    )
    .sort((a, b) => a.event.starts_at - b.event.starts_at)
    .slice(0, 5)
  if (!items.length) return null
  return (
    <Surface radius="lg" tone="low" pad="lg" gap="md">
      <Row gap="sm">
        <CalendarDays size={18} />
        <h2 className="font-medium">Upcoming</h2>
      </Row>
      {items.map(({ place, event }) => (
        <Row key={place.id + '/' + event.channel + '/' + event.id} gap="sm" wrap>
          <Stack gap="2xs" place="min-w-0 flex-1">
            <EventTitle event={event} />
            <Covered what="channel" look="text-xs text-on-surface-variant">
              <Masked
                text={
                  place.kind === 'hostedServer'
                    ? place.server
                    : (place.app.useP2p.getState().servers[place.room]?.name ?? 'Peer server')
                }
              />
              {' · '}
              <Masked text={roomName(place, event.channel) ?? 'Room'} />
            </Covered>
            <EventTime event={event} now={now} />
          </Stack>
          <NotifyMe place={place} event={event} />
          <Button
            onClick={() => {
              if (client.shown() !== account && !client.show(account)) return
              void openRoom(place, event.channel)
            }}
          >
            Open room
          </Button>
        </Row>
      ))}
    </Surface>
  )
}
