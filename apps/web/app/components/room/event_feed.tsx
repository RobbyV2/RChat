'use client'

import { CalendarDays } from 'lucide-react'
import { useState } from 'react'
import { useAccount, useStore } from '../../lib/client/react'
import { serverName } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import { HostedServer } from '../../lib/place/place'
import { openEvents, roomEvents, upcoming } from '../../lib/place/room_events'
import { canReadEvents, eventMember } from '../../lib/room_event_navigation'
import { eventKind } from '../../lib/room_events'
import { Button, Select } from '../controls'
import { Inset, Stack, Surface, Row } from '../layout'
import { useNameLabels } from '../name'
import { UpcomingEventCard, useEventNow, useUpcomingEvents } from './room_event_card'

export function ServerEventsButton({ place }: { place: HostedServer }) {
  const member = useStore(s => eventMember(s, place.server))
  if (!member) return null
  return <ScheduleButton place={place} />
}

function ScheduleButton({ place }: { place: HostedServer }) {
  const page = useLive(roomEvents(place).state)
  const now = useEventNow(page.events)
  const events = upcoming(page, now)
  // Give organizers an entry point even for their first event.
  if (!events.length && !page.manageable.length) return null
  return (
    <Inset pad="xs" inset="sides">
      <Button
        data-server-events=""
        label="Events"
        variant="tonal"
        align="start"
        icon={CalendarDays}
        place="w-full"
        onClick={() => {
          if (eventMember(place.account.store.getState(), place.server)) openEvents(place)
        }}
      >
        Events
        {events.length > 0 && (
          <span className="ml-auto text-xs">
            {events.some(e => e.status === 'live') ? 'Live' : events.length}
          </span>
        )}
      </Button>
    </Inset>
  )
}

const filters = [
  ['', 'All events'],
  ['live', 'Live now'],
  ['mine', 'Interested'],
  ['stage', 'Stages'],
  ['voice', 'Voice'],
  ['channel', 'Text channels'],
  ['external', 'Elsewhere'],
] as const

export function EventFeed() {
  const account = useAccount()
  const enabled = useStore(canReadEvents)
  const servers = useStore(s => s.me?.servers)
  const [filter, setFilter] = useState('')
  const say = useNameLabels()
  const { items, now } = useUpcomingEvents('hosted')
  if (!enabled || account.mode !== 'shown') return null
  const rows = items.filter(
    ({ event }) =>
      !filter ||
      (filter === 'mine'
        ? event.mine
        : filter === 'live'
          ? event.status === 'live'
          : eventKind(event) === filter)
  )
  return (
    <Stack as="section" aria-label="Upcoming events" gap="md">
      <Row gap="sm" wrap>
        <Select
          label="Filter events"
          labelShown={false}
          value={filter}
          basis={28}
          place="max-w-full"
          onChange={e => setFilter(e.target.value)}
        >
          {filters.map(([key, label]) => (
            <option key={key} value={key}>
              {label}
            </option>
          ))}
        </Select>
        {!!servers?.length && (
          <Select
            label="Server calendar"
            labelShown={false}
            value=""
            basis={28}
            place="max-w-full"
            onChange={e => {
              const name = e.target.value
              if (name && eventMember(account.store.getState(), name))
                openEvents(HostedServer.open(account, name))
            }}
          >
            <option value="" disabled>
              Server calendar
            </option>
            {servers
              .filter(s => eventMember(account.store.getState(), s.name))
              .map(s => (
                <option key={s.name} value={s.name}>
                  {say(serverName(s))}
                </option>
              ))}
          </Select>
        )}
      </Row>
      {rows.map(({ place, event }) => (
        <Surface
          key={place.id + '/' + event.id}
          as="article"
          tone="low"
          radius="lg"
          pad="md"
          gap="xs"
        >
          <UpcomingEventCard place={place} event={event} now={now} />
        </Surface>
      ))}
      {!rows.length && (
        <Inset role="status" pad="lg" ink="muted" text="sm" look="text-center">
          {filter
            ? 'No matching events coming up.'
            : 'No events coming up. Open a server calendar to see the full schedule or plan an event.'}
        </Inset>
      )}
    </Stack>
  )
}
