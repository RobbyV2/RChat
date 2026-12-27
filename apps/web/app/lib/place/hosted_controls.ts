import { ask, ops } from '../asks'
import type { RoomStatus } from '../api/gen'
import type { HostedServer } from './place'
import { eventRequest, joinedRoom } from './room_events'

export type MuteSpan = 'empty' | 'hour' | 'day'
export type KeepOut = 5 | 15 | 60 | 1440 | null
export type StageCommand =
  | { action: 'mute'; username: string; span: MuteSpan }
  | { action: 'unmute' | 'invite' | 'move_up' | 'move_down'; username: string }
  | { action: 'disconnect'; username: string; minutes: KeepOut }
  | { action: 'lower'; username?: string }
  | { action: 'answer'; accept: boolean; by: string }
  | { action: 'start'; topic: string; everyone: boolean }
  | { action: 'end' }
  | { action: 'spotlight'; users: string[] }

export function controlsVisible(place: HostedServer, id: number) {
  const { account, server } = place
  const s = account.store.getState()
  const target = account.viewing.instanceTarget(s, server, id)
  return (
    !!s.me?.servers.some(v => v.name === server) &&
    !!s.servers[server]?.channels.some(c => c.id === id && c.kind === 'voice') &&
    !!target &&
    !!account.viewing.canView(target) &&
    joinedRoom(place, String(id))
  )
}

export async function roomStatus(place: HostedServer, id: number): Promise<RoomStatus> {
  if (!controlsVisible(place, id)) throw new Error('Join this room first.')
  const signal = place.account.lifetime.sessionMark()
  const room = await eventRequest(place, ask.call(ops.room_status, { path: { id }, signal }))
  if (room.channel_id !== id || room.server !== place.server || !controlsVisible(place, id))
    throw new Error('The room changed.')
  return room
}

export async function hostedCommand(place: HostedServer, room: RoomStatus, command: StageCommand) {
  const id = room.channel_id
  const { account } = place
  const s = account.store.getState()
  if (room.server !== place.server || !controlsVisible(place, id))
    throw new Error('Join this room first.')
  const me = s.me!.username
  const current = s.voiceStage[id]
  if ((current?.live ?? false) !== room.live || (current?.event_id ?? null) !== room.event_id)
    throw new Error('The stage changed. Open its controls again.')
  const selfDown = command.action === 'move_down' && me === command.username
  if (!room.can_manage && command.action !== 'answer' && !selfDown)
    throw new Error('Only room moderators can do that.')
  const path = { id }
  const signal = account.lifetime.sessionMark()
  switch (command.action) {
    case 'start': {
      const topic = command.topic.trim()
      if (!topic || [...topic].length > 120 || /\p{Cc}/u.test(topic))
        throw new Error('Enter a topic of 1 to 120 characters.')
      if (command.everyone && (!room.can_announce || room.live))
        throw new Error('You can’t announce this stage to everyone.')
      return eventRequest(
        place,
        ask.call(ops.start_stage, {
          path,
          body: { topic, notify: command.everyone ? 'everyone' : 'none' },
          signal,
        })
      )
    }
    case 'end':
      return eventRequest(place, ask.call(ops.end_event, { path, signal }))
    case 'answer':
      if (command.by !== room.invited_by) throw new Error('This invitation has changed.')
      return eventRequest(
        place,
        ask.call(ops.answer_invite, {
          path,
          body: { by: command.by, accept: command.accept },
          signal,
        })
      )
    case 'invite':
    case 'move_up':
      return eventRequest(
        place,
        ask.call(ops.offer_speaker, {
          path,
          body: {
            username: command.username,
            how: command.action === 'invite' ? 'invite' : 'move',
            confirmed: command.action === 'move_up',
          },
          signal,
        })
      )
    case 'mute':
      return eventRequest(
        place,
        ask.call(ops.mute_member, {
          path: { id, username: command.username },
          body: { span: command.span },
          signal,
        })
      )
    case 'unmute':
      return eventRequest(
        place,
        ask.call(ops.unmute_member, {
          path: { id, username: command.username },
          signal,
        })
      )
    case 'disconnect':
      return eventRequest(
        place,
        ask.call(ops.disconnect_member, {
          path: { id, username: command.username },
          body: { keep_out_minutes: command.minutes },
          signal,
        })
      )
    case 'lower':
      return eventRequest(
        place,
        ask.call(ops.lower_hands, {
          path,
          query: { username: command.username ?? null },
          signal,
        })
      )
    case 'move_down':
      s.stageAction(id, { action: 'move_down', username: command.username })
      break
    case 'spotlight':
      s.stageAction(id, { action: 'spotlight', users: command.users })
      break
  }
}

export function nextSpotlight(before: readonly string[], key: string) {
  return before.includes(key) ? before.filter(k => k !== key) : [...before, key]
}
