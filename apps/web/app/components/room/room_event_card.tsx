'use client'

import { useEffect, useReducer, useState } from 'react'
import { Bell, BellOff, CalendarDays, Info } from 'lucide-react'
import { useShallow } from 'zustand/react/shallow'
import { useAccount, useStore } from '../../lib/client/react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { client } from '../../lib/client/client'
import { ask, ops, sendTo } from '../../lib/asks'
import { useLive, useWatch } from '../../lib/place/react'
import { HostedServer, P2pRoom } from '../../lib/place/place'
import { notAName } from '../../lib/names'
import { time } from '../../lib/platform/time'
import { errorText } from '../../lib/slices/ctx'
import { canReadEvents } from '../../lib/room_event_navigation'
import {
  EVENT_GRACE,
  eventKind,
  eventKindLabel,
  featuredEvent,
  relativeStart,
  statusAt,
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
import { Button, IconButton } from '../controls'
import { Masked } from '../ui'
import { Row, Stack, Surface } from '../layout'
import { Covered } from '../covered'
import { EventMetadata } from './event_metadata'
import { EventStage } from './room_event_stage'
import { LiveStageLine } from './live_stage'

type CardProps = { place: EventPlace; event: ScheduledStage }

// Refresh relative text periodically, but never round an event boundary up
// to the next poll. Empty rooms and live stages only need socket updates.
export function nextEventUpdate(events: readonly ScheduledStage[], now: number, channel?: string) {
  let next = Infinity
  for (const event of events) {
    if (channel !== undefined && event.channel !== channel) continue
    const status = statusAt(event, now)
    if (status === 'scheduled') {
      const start = event.starts_at
      next = Math.min(next, now + 30, start > now ? start : start + EVENT_GRACE)
    } else if (status === 'live' && eventKind(event) !== 'stage' && event.ends_at !== null) {
      next = Math.min(next, now + 30, event.ends_at)
    }
  }
  return next
}

export function useEventNow(events: readonly ScheduledStage[], channel?: string) {
  const [tick, refresh] = useReducer((n: number) => n + 1, 0)
  const clock = time()
  const now = Math.floor(clock.now() / 1000)
  const next = nextEventUpdate(events, now, channel)
  useEffect(() => {
    if (!Number.isFinite(next)) return
    return clock.after(Math.max(1, next * 1000 - clock.now()), refresh)
  }, [clock, next, tick])
  return now
}

function eventWhen(event: ScheduledStage, now: number) {
  switch (statusAt(event, now)) {
    case 'live':
      return <span className="font-semibold text-primary">Live now</span>
    case 'ended':
      return 'Ended'
    case 'cancelled':
      return 'Cancelled'
    case 'scheduled':
      return relativeStart(event.starts_at, now)
  }
}

export function EventTime({ event, now }: { event: ScheduledStage; now: number }) {
  return (
    <EventMetadata event={event} status={eventWhen(event, now)} interested={event.interested} />
  )
}

export function NotifyMe({ place, event, now }: CardProps & { now?: number }) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  if ((now === undefined ? event.status : statusAt(event, now)) !== 'scheduled') return null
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
    <Stack gap="xs" align="start" place="max-w-full">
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
    <Covered what="title" dir="auto" look="font-medium wrap-anywhere">
      <Masked text={event.title} />
    </Covered>
  )
}

type RoomProps = { place: EventPlace; channel: string }

const isLiveStage = (event: ScheduledStage | undefined, now: number) =>
  event && eventKind(event) === 'stage' && statusAt(event, now) === 'live'

export function RoomEventLine({ place, channel }: RoomProps) {
  const page = useLive(roomEvents(place).state)
  const now = useEventNow(page.events, channel)
  const first = featuredEvent(page, now, channel)
  if (!first)
    return place.kind === 'hostedServer' ? <LiveStageLine place={place} channel={channel} /> : null
  return (
    <>
      {!isLiveStage(first, now) && place.kind === 'hostedServer' && (
        <LiveStageLine place={place} channel={channel} />
      )}
      <Button
        place="max-w-full self-start"
        title={notAName(
          new Date(first.starts_at * 1000).toLocaleString(undefined, {
            dateStyle: 'medium',
            timeStyle: 'short',
          })
        )}
        onClick={() => openEvents(place, channel)}
        icon={CalendarDays}
      >
        <span className="min-w-0 wrap-anywhere">
          {eventKindLabel(first)} · {eventWhen(first, now)}
        </span>
      </Button>
    </>
  )
}

export function RoomEventHeader({ place, channel }: RoomProps) {
  const page = useLive(roomEvents(place).state)
  const now = useEventNow(page.events, channel)
  const first = featuredEvent(page, now, channel)
  if (!first && !page.manageable.includes(channel))
    return place.kind === 'hostedServer' ? <LiveStageLine place={place} channel={channel} /> : null
  return (
    <Surface tone="plain" pad="xs" inset="bar" gap="xs" place={first ? 'w-full' : 'max-w-full'}>
      {!isLiveStage(first, now) && place.kind === 'hostedServer' && (
        <LiveStageLine place={place} channel={channel} />
      )}
      <Row gap="sm" wrap>
        {first && (
          <>
            <Stack gap="2xs" place="min-w-0 max-w-full grow basis-48" aria-live="polite">
              <EventTitle event={first} />
              <EventTime event={first} now={now} />
            </Stack>
            <NotifyMe key={first.id} place={place} event={first} now={now} />
          </>
        )}
        <Button icon={CalendarDays} onClick={() => openEvents(place, channel)}>
          {first ? 'Events' : 'Schedule event'}
        </Button>
      </Row>
      {first && isLiveStage(first, now) && place.kind === 'hostedServer' && (
        <EventStage place={place} event={first} />
      )}
    </Surface>
  )
}

type Scope = 'hosted' | 'peer'

export function useUpcomingEvents(only?: Scope) {
  const account = useAccount()
  const app = useP2pApp()
  const enabled = useStore(s => only !== 'peer' && canReadEvents(s))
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
  const [loaded, setLoaded] = useState<{ session: AbortSignal; rows: CardProps[] } | null>(null)
  const hosted = enabled && loaded?.session === session && !session.aborted ? loaded.rows : []
  // Permission changes must remove cards immediately, even before a new
  // schedule arrives. Only watch the channels of servers shown on Home.
  useStore(
    useShallow(s => [
      s.me?.is_site_admin,
      s.staffAsk,
      s.staffOpen,
      s.staffShut,
      s.channelLabelEpochs,
      ...hosted.map(({ place }) =>
        place.kind === 'hostedServer' ? s.servers[place.server] : undefined
      ),
    ])
  )
  const rows = [...hosted, ...peerRows]
  const now = useEventNow(rows.map(row => row.event))
  const viewing = account.viewing.useViewing(s => s.revision)
  useEffect(() => {
    let cancelled = false
    const load = async () => {
      const rows: CardProps[] = []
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
  const items: CardProps[] = []
  for (const { place, event } of rows) {
    if (
      place.account !== account ||
      (place.kind === 'p2pRoom' && (only === 'hosted' || app !== place.app))
    )
      continue
    const status = statusAt(event, now)
    if (
      (status === 'live' || status === 'scheduled') &&
      visibleRoom(place, event.channel, eventKind(event))
    )
      items.push({ place, event: status === event.status ? event : { ...event, status } })
  }
  items.sort(
    (a, b) =>
      Number(b.event.status === 'live') - Number(a.event.status === 'live') ||
      a.event.starts_at - b.event.starts_at
  )
  return { items: items.slice(0, 5), now }
}

export function UpcomingEventCard({ place, event, now }: CardProps & { now: number }) {
  const kind = eventKind(event)
  const status = statusAt(event, now)
  if ((status !== 'scheduled' && status !== 'live') || !visibleRoom(place, event.channel, kind))
    return null
  const text = kind === 'channel' || kind === 'external'
  const visit = () => {
    if (!visibleRoom(place, event.channel, kind)) return
    if (client.shown() !== place.account && !client.show(place.account)) return
    void openRoom(place, event.channel)
  }
  return (
    <Row gap="sm" wrap>
      <Stack gap="2xs" place="min-w-0 max-w-full grow basis-48">
        <EventTitle event={event} />
        <Covered what="channel" look="text-xs wrap-anywhere text-on-surface-variant">
          <Masked
            text={
              place.kind === 'hostedServer'
                ? place.server
                : (place.app.useP2p.getState().servers[place.room]?.name ?? 'Peer server')
            }
          />
          {' · '}
          <Masked text={roomName(place, event.channel) ?? (text ? 'Channel' : 'Room')} />
        </Covered>
        <EventTime event={event} now={now} />
      </Stack>
      <Row gap="xs" wrap place="max-w-full">
        <NotifyMe place={place} event={event} now={now} />
        <Button onClick={visit}>{text ? 'Open channel' : 'Open room'}</Button>
        <IconButton
          icon={Info}
          size="sm"
          label="Event details"
          onClick={() => {
            if (!visibleRoom(place, event.channel, kind)) return
            if (client.shown() !== place.account && !client.show(place.account)) return
            if (!visibleRoom(place, event.channel, kind)) return
            place.account.store
              .getState()
              .openDialog({ kind: 'room_events', place, channel: event.channel, eventId: event.id })
          }}
        />
      </Row>
    </Row>
  )
}

export function UpcomingEvents({ only, compact = false }: { only?: Scope; compact?: boolean }) {
  const { items, now } = useUpcomingEvents(only)
  if (!items.length) return null
  const cards = items.map(({ place, event }) => (
    <UpcomingEventCard
      key={place.id + '/' + event.channel + '/' + event.id}
      place={place}
      event={event}
      now={now}
    />
  ))
  if (compact) return <Stack gap="sm">{cards}</Stack>
  return (
    <Surface radius="lg" tone="low" pad="lg" gap="md">
      <Row gap="sm">
        <CalendarDays size={18} />
        <h2 className="font-medium">Upcoming</h2>
      </Row>
      {cards}
    </Surface>
  )
}
