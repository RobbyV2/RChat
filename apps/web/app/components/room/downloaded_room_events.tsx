'use client'

import type { Edition } from '../../lib/offline/download'
import { plural } from '../../lib/bytes'
import { Stack, Surface } from '../layout'
import { Masked } from '../ui'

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
        to check for changes or join a stage.
      </p>
      {!copy.schedule.events.length && <p>No events were scheduled when you saved this room.</p>}
      {copy.schedule.events.map(event => (
        <Surface key={event.id} tone="low" radius="lg" pad="md" gap="xs">
          <h3 dir="auto" className="font-medium break-words">
            <Masked text={event.title} />
          </h3>
          <p className="text-sm text-on-surface-variant">
            {event.status === 'live' && 'Live when saved · '}
            {new Date(event.starts_at * 1000).toLocaleString()}
            {event.ends_at !== null && ' to ' + new Date(event.ends_at * 1000).toLocaleString()}
          </p>
          {event.description && (
            <p dir="auto" className="whitespace-pre-wrap break-words text-sm">
              <Masked text={event.description} />
            </p>
          )}
        </Surface>
      ))}
    </Stack>
  )
}
