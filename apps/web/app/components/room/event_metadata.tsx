import type { ReactNode } from 'react'
import { eventKind, eventKindLabel, type EventDetails } from '../../lib/room_events'
import { Covered } from '../covered'
import { Stack } from '../layout'
import { Masked } from '../ui'

type Schedule = Pick<EventDetails, 'kind' | 'location' | 'starts_at' | 'ends_at'>

// Use the viewer's local date for each endpoint, including across midnight.
// A clock change can otherwise make the end appear earlier than the start.
function LocalTimes({ event }: { event: Schedule }) {
  const start = new Date(event.starts_at * 1000)
  const end = event.ends_at === null ? null : new Date(event.ends_at * 1000)
  const timeStyle = end && start.getTimezoneOffset() !== end.getTimezoneOffset() ? 'long' : 'short'
  return (
    <span className="tabular-nums">
      <time dateTime={start.toISOString()}>
        {start.toLocaleString(undefined, { dateStyle: 'medium', timeStyle })}
      </time>
      {end && (
        <>
          {' – '}
          <time dateTime={end.toISOString()}>
            {end.toDateString() === start.toDateString()
              ? end.toLocaleTimeString(undefined, { timeStyle })
              : end.toLocaleString(undefined, { dateStyle: 'medium', timeStyle })}
          </time>
        </>
      )}
    </span>
  )
}

// The caller supplies either a current status or a saved snapshot's status.
// A location is untrusted text, even if it happens to look like a URL.
export function EventMetadata({
  event,
  status,
  interested,
}: {
  event: Schedule
  status?: ReactNode
  interested?: number | null
}) {
  return (
    <Stack as="span" gap="3xs" look="text-xs wrap-anywhere text-on-surface-variant">
      <span>
        {eventKindLabel(event)}
        {status && <> · {status}</>}
        {interested != null && <> · {interested} interested</>}
      </span>
      <LocalTimes event={event} />
      {eventKind(event) === 'external' && event.location && (
        <Covered what="place" dir="auto" look="wrap-anywhere">
          <Masked text={event.location} />
        </Covered>
      )}
    </Stack>
  )
}
