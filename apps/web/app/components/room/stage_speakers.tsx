'use client'

import type { VoiceStageState } from '../../lib/api/gen'
import { liveStage } from '../../lib/hosted_stage'
import type { HostedServer } from '../../lib/place/place'
import { joinedRoom, roomEvents, visibleRoom } from '../../lib/place/room_events'
import { eventKind, type ScheduledStage } from '../../lib/room_events'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row, Stack } from '../layout'
import { Masked } from '../ui'

type SpeakerAction = 'mute' | 'unmute' | 'move_down'

// Validate the current seat and event on every click. A replaced stage can
// still have the same speaker, but the old control must no longer act on them.
export function changeSpeaker(
  place: HostedServer,
  event: ScheduledStage,
  username: string,
  action: SpeakerAction
) {
  const { store } = place.account
  const s = store.getState()
  const id = Number(event.channel)
  const stage = liveStage(place, id)
  if (
    !s.me ||
    !visibleRoom(place, event.channel, 'stage') ||
    eventKind(event) !== 'stage' ||
    event.status !== 'live' ||
    !joinedRoom(place, event.channel) ||
    stage?.event_id !== Number(event.id) ||
    !s.voiceUsers[id]?.includes(username)
  )
    return false
  if (s.me.username === username) {
    if (action !== 'move_down') return false
  } else if (
    s.servers[place.server]?.creator === username ||
    !event.canManage ||
    !roomEvents(place).state.get().manageable.includes(event.channel)
  )
    return false
  if (action === 'move_down') {
    if (!stage.speakers.includes(username)) return false
    s.stageAction(id, { action, username })
  } else {
    const muted = action === 'mute'
    if (muted === stage.muted.includes(username) || (muted && !stage.speakers.includes(username)))
      return false
    s.stageAction(id, { action: 'mute', username, muted })
  }
  return true
}

export function StageSpeakers({
  place,
  event,
  stage,
}: {
  place: HostedServer
  event: ScheduledStage
  stage: VoiceStageState
}) {
  const s = place.account.store.getState()
  const me = s.me?.username
  if (!me || !event.canManage) return null
  const owner = s.servers[place.server]?.creator
  const others = [...new Set([...stage.speakers, ...stage.muted])].filter(
    user => user !== me && user !== owner && s.voiceUsers[Number(event.channel)]?.includes(user)
  )
  if (!others.length) return null
  return (
    <Stack gap="xs">
      <h3 className="text-sm font-medium">Speakers and muted members</h3>
      {others.map(user => {
        const muted = stage.muted.includes(user)
        return (
          <Row key={user} gap="xs" wrap>
            <Stack gap="3xs" place="grow basis-32" look="wrap-anywhere">
              <Covered what="channel">
                <Masked text={user} />
              </Covered>
              {muted && <span className="text-xs">Muted by a moderator</span>}
            </Stack>
            <Button onClick={() => changeSpeaker(place, event, user, muted ? 'unmute' : 'mute')}>
              {muted ? 'Unmute' : 'Mute'}
            </Button>
            {stage.speakers.includes(user) && (
              <Button onClick={() => changeSpeaker(place, event, user, 'move_down')}>
                Move to audience
              </Button>
            )}
          </Row>
        )
      })}
    </Stack>
  )
}
