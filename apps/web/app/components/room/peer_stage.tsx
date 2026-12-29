'use client'

import { useState } from 'react'
import { p2pName } from '../../lib/names'
import type { P2pRoom } from '../../lib/place/place'
import type { Stage, StageState } from '../../lib/place/stage'
import type { PeerStageAction } from '../../lib/p2p/stage_live'
import type { StageView } from '../../lib/p2p/stage_floor'
import { guestIdOf } from '../../lib/p2p/voice_guests'
import { Button, Select, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { Covered } from '../covered'
import { Dialog, Masked } from '../ui'

type Props = { place: P2pRoom; ch: string; stage: Stage; state: StageState }
type Action = (a: PeerStageAction) => void

function Members({
  stage,
  state,
  view,
  act,
}: {
  stage: Stage
  state: StageState
  view: StageView
  act: Action
}) {
  const [seconds, setSeconds] = useState(0)
  const [keep, setKeep] = useState(300)
  const [confirm, setConfirm] = useState<string | null>(null)
  const me = state.self
  const order = [...new Set([...view.hands, ...state.users, ...view.muted, ...view.keptOut])]
  return (
    <Stack gap="md">
      <Select
        label="Mute duration"
        value={seconds}
        onChange={e => setSeconds(Number(e.target.value))}
      >
        <option value={0}>Until the room empties</option>
        <option value={3600}>1 hour</option>
        <option value={86400}>1 day</option>
      </Select>
      <Select
        label="Keep out after disconnecting"
        value={keep}
        onChange={e => setKeep(Number(e.target.value))}
      >
        <option value={300}>5 minutes</option>
        <option value={900}>15 minutes</option>
        <option value={3600}>1 hour</option>
        <option value={86400}>1 day</option>
      </Select>
      {view.hands.length > 0 && (
        <Button onClick={() => act({ action: 'lower' })}>Lower every hand</Button>
      )}
      {order.map(ik => {
        if (guestIdOf(ik) !== null) return null
        const user = stage.user(ik)
        const speaker = view.speakers.includes(ik)
        const muted = view.muted.includes(ik)
        const kept = view.keptOut.includes(ik)
        const older = view.older.includes(ik)
        const invited = view.invitations.includes(ik)
        const here = state.users.includes(ik)
        const may = view.manageable.includes(ik)
        return (
          <Surface key={ik} pad="sm" gap="xs" tone="base">
            <Row wrap gap="xs">
              <Name
                of={p2pName(user.display_name || 'P2P member', ik === me)}
                look="truncate font-medium"
              />
              {ik === me && <span className="text-xs">You</span>}
              {view.hands.includes(ik) && <span className="text-xs text-primary">Hand raised</span>}
              {speaker && <span className="text-xs">Speaker</span>}
              {older && <span className="text-xs">Older app</span>}
              {invited && <span className="text-xs">Invited</span>}
              {muted && (
                <span className="text-xs">
                  {view.muteUntil[ik]
                    ? 'Muted until ' + new Date(view.muteUntil[ik]).toLocaleString()
                    : 'Muted until the room empties'}
                </span>
              )}
            </Row>
            <Row gap="xs" wrap look="empty:hidden">
              {view.sid && here && !kept && !speaker && ik !== me && (
                <>
                  {may && !older && !invited && (
                    <Button onClick={() => act({ action: 'invite', username: ik })}>
                      Invite to speak
                    </Button>
                  )}
                  {invited && may && (
                    <Button onClick={() => act({ action: 'move_down', username: ik })}>
                      Cancel invite
                    </Button>
                  )}
                  {view.hands.includes(ik) && (
                    <Button onClick={() => act({ action: 'lower', username: ik })}>
                      Lower hand
                    </Button>
                  )}
                  {may && (
                    <Button
                      onClick={() => {
                        if (older && confirm !== ik) return setConfirm(ik)
                        setConfirm(null)
                        act({ action: 'move_up', username: ik })
                      }}
                    >
                      {older && confirm === ik
                        ? 'Their mic may already be on. Move to stage?'
                        : 'Move to stage'}
                    </Button>
                  )}
                </>
              )}
              {view.sid && here && speaker && (
                <>
                  {may && ik !== me && (
                    <Button onClick={() => act({ action: 'move_down', username: ik })}>
                      Move to audience
                    </Button>
                  )}
                  {[
                    ik,
                    ...(state.mesh?.some(u => u.ik === ik && u.screen) ? [ik + ':screen'] : []),
                  ].map(key => {
                    const spot = view.spotlight.includes(key)
                    const users = spot
                      ? view.spotlight.filter(k => k !== key)
                      : [...view.spotlight, key]
                    return (
                      <Button
                        key={key}
                        disabled={users.length > 4}
                        onClick={() => act({ action: 'spotlight', users })}
                      >
                        {spot ? 'Remove spotlight' : 'Spotlight'}
                        {key !== ik ? ' share' : ''}
                      </Button>
                    )
                  })}
                </>
              )}
              {may && (here || muted) && (
                <Button
                  onClick={() =>
                    act(
                      seconds && !muted
                        ? { action: 'mute_for', username: ik, seconds }
                        : { action: 'mute', username: ik, muted: !muted }
                    )
                  }
                >
                  {muted ? 'Unmute' : 'Mute'}
                </Button>
              )}
              {may &&
                ik !== me &&
                (kept ? (
                  <Button onClick={() => act({ action: 'allow', username: ik })}>Allow back</Button>
                ) : (
                  here && (
                    <Button
                      variant="danger"
                      onClick={() => act({ action: 'keepout', username: ik, seconds: keep })}
                    >
                      Disconnect
                    </Button>
                  )
                ))}
            </Row>
          </Surface>
        )
      })}
    </Stack>
  )
}

function Panel({
  stage,
  state,
  view,
  act,
  close,
}: {
  stage: Stage
  state: StageState
  view: StageView
  act: Action
  close: () => void
}) {
  const [topic, setTopic] = useState(view.topic ?? '')
  const valid = !!topic.trim() && Array.from(topic.trim()).length <= 120
  return (
    <Dialog title="Room controls" onClose={close} full>
      <Stack gap="md">
        <TextField
          label="Stage topic"
          value={topic}
          onChange={e => setTopic(e.target.value)}
          maxLength={240}
        />
        <Row gap="xs" wrap>
          {!view.sid ? (
            <>
              <Button
                variant="filled"
                disabled={!valid}
                onClick={() => act({ action: 'start', topic })}
              >
                Start stage
              </Button>
              <Button disabled={!valid} onClick={() => act({ action: 'rehearse', topic })}>
                Start rehearsal
              </Button>
            </>
          ) : (
            <>
              <Button
                disabled={!valid || topic.trim() === view.topic}
                onClick={() => act({ action: 'topic', topic })}
              >
                Change topic
              </Button>
              {!view.scheduled && (
                <>
                  <Button onClick={() => act({ action: 'live', on: !view.on })}>
                    {view.on ? 'Rehearse' : 'Go live'}
                  </Button>
                  <Button variant="danger" onClick={() => act({ action: 'end' })}>
                    End stage
                  </Button>
                </>
              )}
            </>
          )}
        </Row>
        <Members stage={stage} state={state} view={view} act={act} />
      </Stack>
    </Dialog>
  )
}

export function PeerStageBar({ place, ch, state, stage }: Props) {
  const [panel, setPanel] = useState(false)
  const view = state.peerStage
  const me = state.self
  if (!me || !view || (!state.joined && (!view.sid || view.status === 'lapsed'))) return null
  const speaker = view.speakers.includes(me)
  const act: Action = action =>
    void place.app.p2pVoice.stageAction(place.room, ch, me, view.sid, action)
  const invite = view.invited
  if (!view.sid && !view.moderator && !view.muted.includes(me)) return null
  return (
    <Surface tone="plain" pad="xs" inset="bar" place="max-w-full" gap="xs">
      <Row gap="sm" wrap>
        {view.sid && view.status !== 'lapsed' && (
          <>
            <span className="text-xs font-semibold text-primary" role="status">
              {view.status === 'frozen'
                ? 'Frozen · No moderator here'
                : view.on
                  ? 'LIVE'
                  : 'Rehearsal'}
            </span>
            {view.topic && (
              <Covered what="channel" look="min-w-0 truncate">
                <Masked text={view.topic} />
              </Covered>
            )}
          </>
        )}
        {state.joined && (
          <>
            {view.meshFull && <span role="status">This stage is full on the speakers’ side.</span>}
            {view.muted.includes(me) && <span className="text-xs">Muted by a moderator</span>}
            {view.sid && (
              <>
                {speaker && (
                  <Button onClick={() => act({ action: 'move_down', username: me })}>
                    Step down
                  </Button>
                )}
                {!speaker && view.moderator && (
                  <Button onClick={() => act({ action: 'move_up', username: me })}>
                    Join the stage
                  </Button>
                )}
                {!speaker &&
                  !view.on &&
                  !invite &&
                  !view.lowered.includes(me) &&
                  view.status === 'live' && (
                    <Button
                      onClick={() =>
                        act({ action: view.hands.includes(me) ? 'lower_hand' : 'raise_hand' })
                      }
                    >
                      {view.hands.includes(me) ? 'Lower hand' : 'Raise hand'}
                    </Button>
                  )}
                {invite && !speaker && view.status === 'live' && (
                  <>
                    <span className="text-sm">You’re invited to speak</span>
                    <Button variant="filled" onClick={() => act({ action: 'accept', invite })}>
                      Accept
                    </Button>
                    <Button onClick={() => act({ action: 'decline', invite })}>Decline</Button>
                  </>
                )}
              </>
            )}
            {view.moderator && (
              <Button variant="tonal" onClick={() => setPanel(true)}>
                {view.sid ? 'Stage controls' : 'Start stage or manage room'}
                {view.hands.length > 0 && ` (${view.hands.length} raised)`}
              </Button>
            )}
          </>
        )}
      </Row>
      {panel && state.joined && view.moderator && (
        <Panel
          key={view.sid ?? 'open'}
          stage={stage}
          state={state}
          view={view}
          act={act}
          close={() => setPanel(false)}
        />
      )}
    </Surface>
  )
}
