import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { StagePanel } from '../../components/room/hosted_stage_controls'
import { RoomEventHeader, RoomEventLine } from '../../components/room/room_event_card'
import { AccountProvider } from '../client/react'
import type { RoomStatus } from '../api/gen'
import { ops } from '../api/gen'
import { stageRestriction } from '../hosted_stage'
import { EMPTY_NOTIFY, setSuppress } from '../notify'
import { hostedCommand, nextSpotlight, roomStatus } from '../place/hosted_controls'
import { HostedServer } from '../place/place'
import { roomEvents } from '../place/room_events'
import { answerOp } from './helpers/api_stub'
import { me, msg, serverDetail, summary, textChannel } from './fixtures'
import { testAccount } from './test_account'

const room: RoomStatus = {
  server: 'town',
  channel_id: 7,
  live: true,
  event_id: null,
  topic: 'Town hall',
  hands: ['listener'],
  invited: ['other'],
  invited_by: null,
  speakers: ['host', 'panel'],
  spotlight: ['panel'],
  muted: [{ username: 'away', until: 10000 }],
  can_manage: true,
  can_announce: true,
}
function setup() {
  const account = testAccount('host')
  account.store.setState(s => ({
    me: me('host', { servers: [summary('town')] }),
    guest: false,
    servers: { town: serverDetail('town', { channels: [{ ...textChannel(7), kind: 'voice' }] }) },
    settings: { ...s.settings, room_events: false },
    voice: { server: 'town', channelId: 7 },
    voiceStage: {
      7: {
        live: true,
        mode: 'stage',
        event_id: null,
        hands: room.hands,
        speakers: room.speakers,
        spotlight: room.spotlight,
        muted: [],
        topic: room.topic,
      },
    },
  }))
  return HostedServer.open(account, 'town')
}

test('a moderator can manage the open room before a stage starts and while it is live', () => {
  const { account } = setup()
  const show = (view: RoomStatus) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <StagePanel
          room={view}
          me="host"
          owner={null}
          users={['host', 'listener', 'panel', 'other']}
          sharing={user => user === 'panel'}
          busy={false}
          act={() => {}}
        />
      </AccountProvider>
    )
  const open = show({
    ...room,
    live: false,
    speakers: [],
    spotlight: [],
    hands: [],
    invited: [],
    topic: null,
  })
  for (const label of [
    'Start stage',
    'Announce this stage to everyone',
    'Until the room empties',
    '1 hour',
    '1 day',
    'Keep out for 15 minutes',
    'Muted until',
    'Away',
    'Unmute',
  ])
    expect(open).toContain(label)
  const active = show(room)
  for (const label of [
    'End stage',
    'Step down',
    'Invite to speak',
    'Move to stage',
    'Cancel invite',
    'Lower every hand',
    'Remove spotlight',
    'Spotlight share',
    'Disconnect',
  ])
    expect(active).toContain(label)
  expect(active).not.toContain('Announce this stage to everyone')
  expect(show({ ...room, can_manage: false })).toBe('')
})

test('a moderator mute applies outside a live stage and spotlight removal preserves order', () => {
  const stage = setup().account.store.getState().voiceStage[7]
  const closed = { ...stage, live: false, mode: 'open', muted: ['panel'] }
  expect(stageRestriction(closed, 'panel')).toBe('moderator')
  expect(stageRestriction(closed, 'listener')).toBeNull()
  expect(nextSpotlight(['alice', 'panel', 'panel:screen'], 'panel')).toEqual([
    'alice',
    'panel:screen',
  ])
  expect(nextSpotlight(['alice'], 'panel:screen')).toEqual(['alice', 'panel:screen'])
})

test('late control actions cannot follow a change of seat, invitation or live event', async () => {
  const place = setup()
  await expect(
    hostedCommand(
      place,
      { ...room, can_manage: false },
      {
        action: 'mute',
        span: 'hour',
        username: 'panel',
      }
    )
  ).rejects.toThrow('moderators')
  await expect(hostedCommand(place, { ...room, event_id: 8 }, { action: 'end' })).rejects.toThrow(
    'changed'
  )
  await expect(
    hostedCommand(place, room, { action: 'answer', by: 'former', accept: true })
  ).rejects.toThrow('changed')
  await expect(
    hostedCommand(place, room, { action: 'start', topic: 'Update', everyone: true })
  ).rejects.toThrow('announce')
  place.account.store.setState({ voiceStage: {} })
  await expect(hostedCommand(place, room, { action: 'end' })).rejects.toThrow('changed')
  place.account.store.setState({ voice: { server: 'elsewhere', channelId: 7 } })
  await expect(hostedCommand(place, room, { action: 'end' })).rejects.toThrow('Join')
})

test('a stage announcement opens its room without joining or requiring scheduled events', async () => {
  const { account } = setup()
  const { store } = account
  const visits: number[] = []
  let joined = false
  store.setState({
    voice: null,
    notifyPrefs: EMPTY_NOTIFY,
    openChannel: async (_server, id, _nav, at) => {
      expect(at).toBeUndefined()
      visits.push(id)
    },
    joinVoice: async () => {
      joined = true
    },
  })
  const send = (id: number) =>
    store.getState().applyWsEvent({
      type: 'message',
      server: 'town',
      channel_id: 7,
      dm_id: null,
      dm_users: null,
      message: msg(id, {
        channel_id: 7,
        kind: 'stage_start',
        content: 'News for @host',
        group_mentions: [{ kind: 'everyone', role_id: null }],
      }),
    })
  send(35)
  expect(store.getState().groupPings.c7.items).toEqual([{ message_id: 35, kinds: ['everyone'] }])
  expect(store.getState().notices).toHaveLength(1)
  await store.getState().notices[0].go()
  expect(visits).toEqual([7])
  expect(joined).toBe(false)
  store.setState({ notices: [], notifyPrefs: setSuppress(EMPTY_NOTIFY, 'town', 'everyone', true) })
  send(36)
  expect(store.getState().notices).toHaveLength(0)
  account.lifetime.endSession()
})

test('a future schedule does not hide an unscheduled live stage from the moderator', () => {
  const place = setup()
  const { account } = place
  account.store.setState(s => ({ settings: { ...s.settings, room_events: true } }))
  const source = roomEvents(place).state
  const initial = source.initial
  source.initial = () => ({
    events: [
      {
        id: '53',
        channel: '7',
        title: 'Tomorrow',
        description: '',
        starts_at: Math.floor(account.time.now() / 1000) + 86400,
        ends_at: null,
        interested: 0,
        mine: false,
        status: 'scheduled',
        canManage: true,
      },
    ],
    busy: false,
    manageable: ['7'],
  })
  try {
    const show = renderToStaticMarkup(
      <AccountProvider session={account}>
        <RoomEventHeader place={place} channel="7" />
        <RoomEventLine place={place} channel="7" />
      </AccountProvider>
    )
    expect(show).toContain('Tomorrow')
    expect(show.split('Town hall')).toHaveLength(3)
  } finally {
    source.initial = initial
  }
})

test('timed actions use the selected account and room path, with explicit durations', async () => {
  const place = setup()
  const calls: string[] = []
  answerOp(place.account.api, ops.room_status, req => {
    expect(req.path.id).toBe(7)
    return room
  })
  answerOp(place.account.api, ops.mute_member, req => {
    calls.push('mute/' + req.path.id + '/' + req.path.username + '/' + req.body?.span)
    return { ok: true }
  })
  answerOp(place.account.api, ops.unmute_member, req => {
    calls.push('unmute/' + req.path.username)
    return { ok: true }
  })
  answerOp(place.account.api, ops.disconnect_member, req => {
    calls.push('disconnect/' + req.path.username + '/' + req.body?.keep_out_minutes)
    return { ok: true }
  })
  const current = await roomStatus(place, 7)
  await hostedCommand(place, current, { action: 'mute', username: 'panel', span: 'hour' })
  await hostedCommand(place, current, { action: 'unmute', username: 'away' })
  await hostedCommand(place, current, { action: 'disconnect', username: 'panel', minutes: 15 })
  expect(calls).toEqual(['mute/7/panel/hour', 'unmute/away', 'disconnect/panel/15'])
})

test('stage requests distinguish a consent prompt from an immediate move and target the current queue', async () => {
  const place = setup()
  const { api, store } = place.account
  const calls: string[] = []
  answerOp(api, ops.offer_speaker, req => {
    calls.push(req.body.how + '/' + req.body.username + '/' + req.body.confirmed)
    return { ok: true }
  })
  answerOp(api, ops.answer_invite, req => {
    calls.push('answer/' + req.body.by + '/' + req.body.accept)
    return { ok: true }
  })
  answerOp(api, ops.lower_hands, req => {
    calls.push('lower/' + (req.query?.username ?? 'all'))
    return { ok: true }
  })
  answerOp(api, ops.start_stage, req => {
    calls.push('start/' + req.body.topic + '/' + req.body.notify)
    return { ok: true }
  })
  await hostedCommand(place, room, { action: 'invite', username: 'listener' })
  await hostedCommand(place, room, { action: 'move_up', username: 'listener' })
  await hostedCommand(
    place,
    { ...room, invited_by: 'panel', can_manage: false },
    {
      action: 'answer',
      by: 'panel',
      accept: false,
    }
  )
  await hostedCommand(place, room, { action: 'lower', username: 'listener' })
  await hostedCommand(place, room, { action: 'lower' })
  store.setState({ voiceStage: {} })
  await hostedCommand(
    place,
    { ...room, live: false },
    {
      action: 'start',
      topic: '  News  ',
      everyone: true,
    }
  )
  expect(calls).toEqual([
    'invite/listener/false',
    'move/listener/true',
    'answer/panel/false',
    'lower/listener',
    'lower/all',
    'start/News/everyone',
  ])
})
