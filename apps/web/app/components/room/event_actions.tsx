'use client'

import { useSyncExternalStore } from 'react'
import type { EventPlace } from '../../lib/place/room_events'
import { canShareEvent, eventShareActions, eventShareLink } from '../../lib/room_event_share'
import type { ScheduledStage } from '../../lib/room_events'
import { Button } from '../controls'

export function EventActions({ place, event }: { place: EventPlace; event: ScheduledStage }) {
  const { account } = place
  const allowed = () => canShareEvent(place, event)
  const visible = useSyncExternalStore(
    place.kind === 'p2pRoom' ? place.app.useP2p.subscribe : account.store.subscribe,
    allowed,
    allowed
  )
  if (!visible) return null
  const { copy, save } = eventShareActions(place, event)
  return (
    <>
      {event.status === 'scheduled' && <Button onClick={save}>Add to calendar</Button>}
      {eventShareLink(place, event) && <Button onClick={copy}>Copy event link</Button>}
    </>
  )
}
