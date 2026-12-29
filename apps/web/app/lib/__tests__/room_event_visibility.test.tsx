import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RoomEventLine } from '../../components/room/room_event_card'
import { ServerEventsButton } from '../../components/room/event_feed'
import { EventStage } from '../../components/room/room_event_stage'
import { changeSpeaker } from '../../components/room/stage_speakers'
import { AccountProvider } from '../client/react'
import { ops, type RoomEvent, type VoiceStageState } from '../api/gen'
import { guestStageOff, liveStage, stageRestriction } from '../hosted_stage'
import { featureAt, isUnsupported } from '../place/feature'
import { HostedServer } from '../place/place'
import { hostedStage, roomEvents } from '../place/room_events'
import { stage } from '../place/stage'
import { voice } from '../place/voice'
import { answerOp } from './helpers/api_stub'
import { drain, me, serverDetail, summary, textChannel } from './fixtures'
import { testAccount } from './test_account'

const live: VoiceStageState = {
  event_id: 23,
  live: true,
  mode: 'stage',
  topic: 'Community call',
  speakers: ['owner', 'host', 'panelist'],
  hands: ['listener'],
  muted: [],
  spotlight: ['host'],
}

const event: RoomEvent = {
  id: 23,
  channel_id: 5,
  server: 'town',
  title: 'Private organizer notes',
  description: 'Private attendance',
  status: 'live',
  starts_at: 5000,
  started_at: 5001,
  ends_at: null,
  created_at: 4200,
  created_by: 'host',
  interested: 5,
  can_manage: true,
  mine: true,
}

function fixture(guest: boolean) {
  const account = testAccount('host')
  account.store.setState(s => ({
    guest,
    guestVoiceName: guest ? '@guest:0000000000000001' : null,
    me: guest ? null : me('host', { servers: [summary('town')] }),
    settings: { ...s.settings, guest_voice_enabled: true, room_events: true },
    servers: {
      town: serverDetail('town', {
        creator: 'owner',
        guest_voice: true,
        channels: [{ ...textChannel(5), kind: 'voice' }],
      }),
    },
    voiceStage: { 5: live },
    voiceServers: { 5: 'town' },
    voiceUsers: { 5: [...live.speakers, ...live.hands] },
  }))
  return HostedServer.open(account, 'town')
}

test('Events uses an unselected sidebar row and keeps the live indicator', () => {
  const place = fixture(false)
  const { account } = place
  Object.assign(account.store.getInitialState(), account.store.getState())
  roomEvents(place).state.initial = () => ({
    events: [hostedStage(event)],
    manageable: ['5'],
    busy: false,
  })
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <ServerEventsButton place={place} />
    </AccountProvider>
  )
  expect(html).toContain('data-server-events')
  expect(html).toContain('aria-label="Events"')
  expect(html).toContain('>Live<')
  expect(html).not.toMatch(/aria-current|app-pill/)
})

test('a public stage shows only the topic and sign-in prompt, even with guest voice on', async () => {
  const place = fixture(true)
  const { account } = place
  const { store } = account
  const show = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <RoomEventLine place={place} channel="5" />
      </AccountProvider>
    )
  const line = show()
  expect(line).toContain('LIVE')
  expect(line).toContain('Community call')
  expect(line).toContain('Sign in to listen')
  for (const hidden of [
    'Notify me',
    'panelist',
    'listener',
    'Private organizer notes',
    'interested',
  ])
    expect(line).not.toContain(hidden)
  const states = featureAt(stage, place)
  const rows = featureAt(voice, place)
  if (isUnsupported(states) || isUnsupported(rows)) throw new Error('Expected hosted voice')
  const room = states.at('5').state.get()
  expect(room.join).toEqual({ kind: 'shut', line: 'Sign in to listen' })
  expect(room.users).toEqual([])
  expect(rows.channel('5').get().off).toBe('Sign in to listen')
  expect(rows.channel('5').get().seats).toEqual([])
  let opened = 0
  store.setState({
    openChannel: async () => {
      ++opened
    },
  })
  await store.getState().joinVoice('town', 5)
  expect(opened).toBe(0)
  expect(store.getState().voice).toBeNull()
  store.setState({ voiceStage: { 5: { ...live, live: false } } })
  expect(show()).toBe('')
  expect(guestStageOff(store.getState(), 5)).toBeNull()
})

test('no topic is shown for a stale channel list, wrong server or removed channel', () => {
  const place = fixture(true)
  const { store } = place.account
  expect(liveStage(place, 5)).toBe(live)
  store.setState({ voiceServers: { 5: 'other' } })
  expect(liveStage(place, 5)).toBeNull()
  store.setState({ voiceServers: { 5: 'town' }, channelLabelEpoch: 1 })
  expect(liveStage(place, 5)).toBeNull()
  store.setState({ channelLabelEpochs: { town: 1 } })
  expect(liveStage(place, 5)).toBe(live)
  store.setState({ servers: {} })
  expect(liveStage(place, 5)).toBeNull()
})

test('a guest already seated in an open room leaves when the live stage arrives', () => {
  const { account } = fixture(true)
  const { store } = account
  let leaves = 0
  store.setState({
    voice: { server: 'town', channelId: 5 },
    voiceStage: {},
    leaveVoice: () => {
      ++leaves
      store.setState({ voice: null })
    },
  })
  const update = (id: number) =>
    store
      .getState()
      .applyWsEvent({ type: 'voice_stage', channel_id: id, server: 'town', stage: live })
  update(6)
  expect(leaves).toBe(0)
  update(5)
  expect(leaves).toBe(1)
  expect(store.getState().voice).toBeNull()
})

test('speaker controls are scoped to the current seat, moderator permission and event', async () => {
  const place = fixture(false)
  const { account } = place
  const { store } = account
  const sent: unknown[] = []
  const item = hostedStage(event)
  store.setState({
    voice: { server: 'town', channelId: 5 },
    stageAction: (id, action) => sent.push([id, action]),
  })
  answerOp(account.api, ops.server_events, () => ({ events: [event], manageable: [5], next: null }))
  const off = roomEvents(place).state.subscribe(() => {})
  const show = (canManage: boolean) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <EventStage place={place} event={{ ...item, canManage }} details />
      </AccountProvider>
    )
  try {
    await drain()
    expect(show(true)).toContain('Mute')
    expect(show(true)).toContain('Move to audience')
    expect(show(false)).not.toContain('panelist')
    expect(show(false)).toContain('Step down')
    expect(changeSpeaker(place, item, 'owner', 'mute')).toBe(false)
    expect(changeSpeaker(place, item, 'listener', 'mute')).toBe(false)
    expect(changeSpeaker(place, item, 'panelist', 'mute')).toBe(true)
    const muted = { ...live, muted: ['panelist'] }
    store.setState({ voiceStage: { 5: muted } })
    expect(show(true)).toContain('Unmute')
    expect(stageRestriction(muted, 'panelist')).toBe('moderator')
    expect(stageRestriction(muted, 'listener')).toBe('audience')
    expect(stageRestriction(muted, 'host')).toBeNull()
    expect(changeSpeaker(place, item, 'panelist', 'mute')).toBe(false)
    expect(changeSpeaker(place, item, 'panelist', 'unmute')).toBe(true)
    store.setState({ voiceStage: { 5: { ...live, event_id: 27 } } })
    expect(changeSpeaker(place, item, 'panelist', 'move_down')).toBe(false)
    store.setState({ voiceStage: { 5: live }, voice: null })
    expect(changeSpeaker(place, item, 'panelist', 'move_down')).toBe(false)
    expect(sent).toEqual([
      [5, { action: 'mute', username: 'panelist', muted: true }],
      [5, { action: 'mute', username: 'panelist', muted: false }],
    ])
  } finally {
    off()
  }
})
