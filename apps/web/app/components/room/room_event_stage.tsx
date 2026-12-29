'use client'

import { useSyncExternalStore } from 'react'
import { liveStage } from '../../lib/hosted_stage'
import { eventKind, type ScheduledStage } from '../../lib/room_events'
import { joinedRoom, openEvents, roomEvents, visibleRoom } from '../../lib/place/room_events'
import type { HostedServer } from '../../lib/place/place'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row, Stack } from '../layout'
import { Masked } from '../ui'
import { changeSpeaker, StageSpeakers } from './stage_speakers'

type Props = { place: HostedServer; event: ScheduledStage; details?: boolean }

// A schedule may already show a new event when the socket still has the
// previous stage. Only offer controls for the event on the current seat.
function activeStage(place: HostedServer, event: ScheduledStage) {
  if (
    eventKind(event) !== 'stage' ||
    event.status !== 'live' ||
    !visibleRoom(place, event.channel, 'stage')
  )
    return null
  const stage = liveStage(place, Number(event.channel))
  return stage?.event_id === Number(event.id) && joinedRoom(place, event.channel) ? stage : null
}

export function EventStage({ place, event, details }: Props) {
  const { store, lifetime } = place.account
  const read = () => activeStage(place, event)
  const stage = useSyncExternalStore(store.subscribe, read, read)
  const me = store.getState().me?.username
  if (!stage || !me) return null
  const speaker = stage.speakers.includes(me)
  const raised = stage.hands.includes(me)
  const role = speaker
    ? stage.muted.includes(me)
      ? 'You’re muted on stage'
      : 'You’re on stage'
    : raised
      ? 'Your hand is raised'
      : 'You’re a listener'
  if (!details)
    return (
      <Row gap="xs" wrap>
        <span role="status" className="text-sm">
          {role}
        </span>
        {event.canManage && stage.hands.length > 0 && (
          <Button onClick={() => openEvents(place, event.channel)}>
            Hands ({stage.hands.length})
          </Button>
        )}
      </Row>
    )
  if (!event.canManage)
    return speaker ? (
      <Button place="self-start" onClick={() => changeSpeaker(place, event, me, 'move_down')}>
        Step down
      </Button>
    ) : null

  const move = (username: string, up: boolean) => {
    const now = read()
    if (
      !now ||
      !roomEvents(place).state.get().manageable.includes(event.channel) ||
      (username !== me && !now.hands.includes(username))
    )
      return
    store.getState().stageAction(Number(event.channel), {
      action: up ? 'move_up' : 'move_down',
      username,
    })
  }
  return (
    <Stack gap="sm">
      <StageSpeakers place={place} event={event} stage={stage} />
      <Row gap="xs" wrap>
        <Button onClick={() => move(me, !speaker)}>
          {speaker ? 'Step down' : 'Join the stage'}
        </Button>
        <span className="text-sm" role="status">
          Hands ({stage.hands.length})
        </span>
      </Row>
      {stage.hands
        .filter(user => user !== me)
        .map(user => (
          <Row key={user} gap="xs" wrap>
            <Covered what="channel" look="wrap-anywhere" place="grow basis-32">
              <Masked text={user} />
            </Covered>
            <Button
              onClick={() =>
                store.getState().askConfirm({
                  title: 'Move to stage?',
                  body: 'On older apps their microphone may turn on as soon as they join the stage.',
                  confirm: 'Move to stage',
                  action: lifetime.inSession(() => move(user, true)),
                })
              }
            >
              Move to stage
            </Button>
          </Row>
        ))}
    </Stack>
  )
}
