'use client'

import type { Edition } from '../../lib/offline/download'
import { plural } from '../../lib/bytes'
import { statusAt } from '../../lib/room_events'
import { Covered } from '../covered'
import { Stack, Surface } from '../layout'
import { Masked } from '../ui'
import { EventMetadata } from './event_metadata'

export function savedCount(copy: Edition) {
  return copy.schedule
    ? 'Room · ' + plural(copy.schedule.events.length, 'event')
    : (copy.forum ? 'Forum · ' : '') + plural(copy.held, 'message')
}

export function DownloadedRoomEvents({ copy }: { copy: Edition }) {
  if (!copy.schedule) return null
  return (
    <Stack gap="md">
      <p className="text-sm text-on-surface-variant">
        Schedule saved {new Date(copy.synced * 1000).toLocaleString()}. Times are local. Reconnect
        to check for changes.
      </p>
      {!copy.schedule.events.length && <p>No events were scheduled when you saved this room.</p>}
      {copy.schedule.events.map(event => (
        <Surface key={event.id} tone="low" radius="lg" pad="md" gap="xs">
          <Covered as="h3" what="title" dir="auto" look="font-medium wrap-anywhere">
            <Masked text={event.title} />
          </Covered>
          <EventMetadata
            event={event}
            status={statusAt(event, copy.synced) === 'live' && 'Live when saved'}
          />
          {event.description && (
            <Covered
              as="p"
              what="preview"
              dir="auto"
              look="whitespace-pre-wrap wrap-anywhere text-sm"
            >
              <Masked text={event.description} />
            </Covered>
          )}
        </Surface>
      ))}
    </Stack>
  )
}
