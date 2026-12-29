import { expect, test } from 'bun:test'
import { client } from '../client/client'
import { watchCallCues } from '../call_sounds'
import { remoteCallAction, RemoteVoiceSeat, relaySignal, voiceBlock } from '../remote/voice'
import { defaultRelays } from '../relays'
import { remoteEvent, sendRemote, watchRemote } from '../remote/stream'
import { RtcManager } from '../rtc'
import { DEFAULT_SHARE_OPTIONS } from '../screen_options'
import { useShareOptions, useShareSetup } from '../screen_share'
import { drain } from './fixtures'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const room = { host: 'holder.example:8443', server: 'club', channel: 12 }
const rights = { speak: true, video: true, camera: true, screen: true }
const me = 'alice@member.example:9443'
const bob = 'bob@third.example:8443'
const state = { type: 'voice_state', server: 'club', channel_id: 12, users: [me, bob, 'sam'] }
const signal = {
  type: 'rtc_signal',
  from: bob,
  to: me,
  channel_id: 12,
  dm_id: null,
  payload: { description: { type: 'offer', sdp: 'v=0' }, sid: 'abc' },
}

function session() {
  const account = testAccount('alice', 'https://member.example:9443')
  account.store.setState(s => ({
    instanceHost: 'member.example:9443',
    settings: {
      ...s.settings,
      calls: true,
      video: true,
      screen_share: true,
      fed: true,
      fed_servers_out: 'any',
    },
    wsStatus: 'green',
  }))
  return account
}

function call(account = session(), options = room) {
  const sent: Record<string, unknown>[] = []
  const received: unknown[] = []
  const rosters: string[][] = []
  const opened: unknown[] = []
  let listener: ((event: unknown) => void) | undefined
  const seat = own(
    new RemoteVoiceSeat(account, options, {
      watch: fn => {
        listener = fn
        return () => {
          listener = undefined
        }
      },
      send: msg => {
        sent.push(msg)
      },
    }),
    seat => seat.dispose()
  )
  seat.setRights(rights)
  seat.rtc.join = async (name, target, muted) => {
    opened.push({ name, target, muted })
    seat.rtc.muted = !!muted
  }
  seat.rtc.sync = users => rosters.push(users)
  seat.rtc.onSignal = async (from, payload, scope) => {
    received.push({ from, payload, scope })
  }
  const heard = (ev: unknown) => listener?.(ev)
  const join = async () => {
    await seat.join()
    if (seat.view.get().status === 'notice') await seat.join()
    heard({ type: 'resync' })
    heard(state)
    expect(seat.view.get().status).toBe('joined')
  }
  return { account, seat, sent, received, rosters, opened, heard, join }
}

test('direct voice asks before capture once per host, including its port, for this session', async () => {
  const { seat, account, opened, sent, heard } = call()
  await seat.join()
  expect(seat.view.get().status).toBe('notice')
  expect(opened).toHaveLength(0)
  expect(sent).toHaveLength(0)
  await seat.join()
  expect(opened).toEqual([{ name: me, target: { channelId: 12 }, muted: true }])
  expect(sent).toEqual([{ type: 'voice_join', channel_id: 12, muted: true, deafened: false }])
  heard(state)
  seat.leave()
  expect(sent.at(-1)).toEqual({ type: 'voice_leave' })
  await seat.join()
  expect(opened).toHaveLength(2)
  seat.leave()
  const other = call(account, { ...room, host: 'holder.example' })
  await other.seat.join()
  expect(other.seat.view.get().status).toBe('notice')
  account.lifetime.endSession()
  await seat.join()
  expect(seat.view.get().status).toBe('notice')
})

test('remote voice accepts only the current channel, roster and recipient, and drops guests and DM frames', async () => {
  const { seat, join, heard, received, rosters } = call()
  await join()
  heard({ ...state, users: [...state.users, '@guest:test'] })
  expect(rosters.at(-1)).toEqual(state.users)
  for (const bad of [
    { ...signal, to: 'someone-else' },
    { ...signal, from: 'stranger' },
    { ...signal, from: '@guest:test' },
    { ...signal, from: me },
    { ...signal, channel_id: 13 },
    { ...signal, dm_id: 12 },
    { ...signal, payload: { candidate: { candidate: 1 } } },
  ])
    heard(bad)
  expect(received).toHaveLength(0)
  heard(signal)
  expect(received).toEqual([{ from: bob, payload: signal.payload, scope: { channelId: 12 } }])
  heard({ ...state, server: 'other', users: [] })
  expect(seat.view.get().status).toBe('joined')
  heard({ ...state, users: [me] })
  heard(signal)
  expect(received).toHaveLength(1)
  heard({ ...state, users: [] })
  expect(seat.view.get().status).toBe('idle')
  expect(client.calls.current()).toBeNull()
})

test('voice moderation and call shortcuts respect forced mutes, stage changes and qualified names with ports', async () => {
  const { seat, heard, join, sent } = call()
  await join()
  const press = remoteCallAction(client.calls.current()!)!
  press('toggleMute')
  expect(sent.at(-1)).toMatchObject({ type: 'voice_audio', muted: false })
  const muted = { type: 'voice_muted', username: me, server: 'club', channel_id: 12, muted: true }
  heard(muted)
  press('toggleMute')
  expect(seat.rtc.muted).toBe(true)
  heard({ ...muted, muted: false })
  expect(seat.rtc.muted).toBe(true)
  press('toggleMute')
  expect(seat.rtc.muted).toBe(false)
  const stage = { live: true, mode: 'stage', speakers: [bob], hands: [], muted: [], spotlight: [] }
  heard({ type: 'voice_stage', server: 'club', channel_id: 12, stage })
  expect(seat.rtc.muted).toBe(true)
  seat.toggleHand()
  expect(sent.at(-1)).toMatchObject({ type: 'voice_stage', action: { action: 'raise_hand' } })
  seat.rtc.peer = name =>
    name === bob
      ? {
          stream: {} as MediaStream,
          screen: null,
          muted: false,
          camOn: false,
          screenOn: false,
          shareId: null,
          picture: null,
        }
      : undefined
  expect(seat.audible()).toHaveLength(1)
  heard({ ...muted, username: bob })
  expect(seat.audible()).toHaveLength(0)
  press('disconnect')
  expect(client.calls.current()).toBeNull()
})

test('remote voice cues follow accepted seat controls, without echoing local state or moderation', async () => {
  const { account, seat, join, heard } = call()
  const cues: string[] = []
  own(
    watchCallCues(
      client.calls,
      (_, sound) => cues.push(sound),
      () => {}
    ),
    stop => stop()
  )
  await join()
  account.store.getState().toggleMute()
  const press = remoteCallAction(client.calls.current()!)!
  press('toggleMute')
  seat.toggleMute()
  seat.toggleDeafen()
  press('toggleDeafen')
  press('toggleMute')
  heard({ type: 'voice_muted', username: me, server: 'club', channel_id: 12, muted: true })
  press('toggleMute')
  seat.leave()
  expect(cues).toEqual(['join', 'unmute', 'mute', 'deafen', 'undeafen', 'unmute', 'leave'])
})

test('guests and disabled accounts cannot open voice, and disconnects invalidate pending capture', async () => {
  const { account, seat, sent, opened } = call()
  account.store.setState({ guest: true })
  await seat.join()
  expect(opened).toHaveLength(0)
  account.store.setState(s => ({ guest: false, settings: { ...s.settings, calls: false } }))
  expect(voiceBlock(account.store.getState())).toContain('Calls')
  await seat.join()
  expect(opened).toHaveLength(0)
  account.store.setState(s => ({ settings: { ...s.settings, calls: true } }))
  await seat.join()
  const capture = Promise.withResolvers<void>()
  const ready = Promise.withResolvers<void>()
  seat.rtc.join = async () => {
    ready.resolve()
    await capture.promise
  }
  const pending = seat.join()
  await ready.promise
  account.lifetime.endSession()
  capture.resolve()
  await pending
  expect(sent).toHaveLength(0)
  expect(client.calls.current()).toBeNull()
})

test('moderator mutes work outside a live stage and a remote speaker can step down only as themselves', async () => {
  const { seat, join, heard, sent } = call()
  await join()
  seat.toggleMute()
  const stage = { live: false, mode: 'open', speakers: [], hands: [], muted: [me], spotlight: [] }
  const event = { type: 'voice_stage', server: room.server, channel_id: room.channel }
  heard({ ...event, stage })
  expect(seat.silenced(me)).toBe(true)
  expect(seat.rtc.muted).toBe(true)
  heard({ ...event, stage: { ...stage, live: true, mode: 'stage', speakers: [me], muted: [] } })
  expect(seat.silenced(me)).toBe(false)
  expect(seat.rtc.muted).toBe(true)
  seat.stepDown()
  expect(sent.at(-1)).toEqual({
    type: 'voice_stage',
    channel_id: room.channel,
    action: { action: 'move_down', username: me },
  })
})

test('a gap after the initial roster, membership termination, and loss of the local socket end media', async () => {
  for (const stop of ['resync', 'member_kicked', 'server_deleted', 'socket', 'calls', 'relay']) {
    const { seat, account, join, heard, sent } = call()
    await join()
    if (stop === 'socket') account.store.setState({ wsStatus: 'red' })
    else if (stop === 'calls')
      account.store.setState(s => ({ settings: { ...s.settings, calls: false } }))
    else if (stop === 'relay') account.ice.setRelay(true)
    else heard({ type: stop, name: 'club', server: 'club', username: me, banned: true })
    expect(seat.view.get().status).toBe('idle')
    expect(sent.at(-1)).toEqual({ type: 'voice_leave' })
    expect(client.calls.current()).toBeNull()
  }
})

test('relay only refuses direct fallback and uses a personal TURN relay without a notice', async () => {
  const { account, seat, sent, opened } = call()
  account.ice.setRelay(true)
  await seat.join()
  expect(seat.view.get().error).toContain('TURN')
  expect(opened).toHaveLength(0)
  account.relays.save({
    ...defaultRelays(),
    relays: [{ url: 'turn:relay.example', username: 'turn-user', credential: 'not-sent' }],
  })
  await seat.join()
  expect(seat.view.get().relay).toBe(true)
  expect(sent).toHaveLength(1)
  expect(JSON.stringify(sent)).not.toContain('not-sent')
})

test('relay only excludes host and reflexive addresses from candidates and SDP', () => {
  const prefix = 'candidate:1 1 udp 1 192.0.2.5 4000 typ '
  for (const [type, allowed] of [
    ['host', false],
    ['srflx', false],
    ['relay raddr 10.0.0.1 rport 123', false],
    ['relay raddr 0.0.0.0 rport 0', true],
    ['relay', true],
  ] as const) {
    const candidate = prefix + type
    expect(relaySignal({ candidate: { candidate } })).toBe(allowed)
    expect(
      relaySignal({ description: { type: 'answer', sdp: 'v=0\r\na=' + candidate + '\r\n' } })
    ).toBe(allowed)
  }
})

test('only a current roster on the matching stream keeps a quiet voice call alive', async () => {
  const time = testClock()
  const account = session()
  const ws = account.conn.ws
  const sent: unknown[] = []
  ws.sendRemote = (host, channel, msg) => {
    expect(host).toBe(room.host)
    expect(channel).toBe(room.channel)
    sent.push(msg.type)
    return true
  }
  const seat = own(
    new RemoteVoiceSeat(account, room, {
      watch: heard => watchRemote(account, room.host, room.channel, heard),
      send: msg => sendRemote(account, room.host, room.channel, msg),
    }),
    s => s.dispose()
  )
  seat.setRights(rights)
  seat.rtc.join = async () => {}
  seat.rtc.sync = () => {}
  await seat.join()
  await seat.join()
  expect(sent).toEqual(['subscribe', 'voice_join'])
  remoteEvent(ws, room.host, 0, { type: 'resync' })
  remoteEvent(ws, room.host, room.channel, state)
  time.advance(30_000)
  expect(sent.at(-1)).toBe('keep')
  remoteEvent(ws, room.host, room.channel, state)
  time.advance(60_000)
  expect(seat.view.get().status).toBe('joined')
  remoteEvent(ws, 'other.example', room.channel, state)
  remoteEvent(ws, room.host, 13, state)
  time.advance(15_001)
  expect(seat.view.get().status).toBe('idle')
  expect(sent.slice(-2)).toEqual(['voice_leave', 'close'])
})

test('the remote seat refreshes its transport only for its own live SFU advertisement', async () => {
  const { seat, account, join, heard } = call()
  let refreshes = 0
  seat.rtc.refreshTransport = () => {
    refreshes++
  }
  const available = {
    type: 'voice_sfu',
    server: room.server,
    channel_id: room.channel,
    ready: true,
  }
  await join()
  heard({ ...available, channel_id: 13 })
  heard({ ...available, server: 'elsewhere' })
  expect(refreshes).toBe(0)
  heard(available)
  heard(available)
  expect(refreshes).toBe(1)
  account.store.setState(s => ({ settings: { ...s.settings, sfu: !s.settings.sfu } }))
  expect(refreshes).toBe(2)
  seat.leave()
  heard(available)
  expect(refreshes).toBe(2)
  await join()
  heard(available)
  expect(refreshes).toBe(3)
})

test('screen capture requires Video and the screen switch, and old setup callbacks cannot start it', async () => {
  const { seat, join, account, heard } = call()
  const picks: boolean[] = []
  seat.rtc.share = async on => {
    picks.push(on)
  }
  await join()
  for (const denied of [{ video: false }, { screen: false }, { speak: false }]) {
    seat.setRights({ ...rights, ...denied })
    seat.chooseShare()
    expect(useShareSetup.getState().start).toBeNull()
  }
  seat.setRights({ ...rights, camera: false })
  seat.chooseShare()
  const stale = useShareSetup.getState().start!
  expect(typeof stale).toBe('function')
  account.store.setState(s => ({ settings: { ...s.settings, screen_share: false } }))
  expect(useShareSetup.getState().start).toBeNull()
  expect(seat.view.get().status).toBe('joined')
  seat.chooseShare()
  expect(useShareSetup.getState().start).toBeNull()
  account.store.setState(s => ({ settings: { ...s.settings, screen_share: true } }))
  stale()
  expect(picks).not.toContain(true)
  seat.chooseShare()
  const beforeMute = useShareSetup.getState().start!
  heard({ type: 'voice_muted', username: me, server: 'club', channel_id: 12, muted: true })
  expect(useShareSetup.getState().start).toBeNull()
  beforeMute()
  expect(picks).not.toContain(true)
})

test('screen audio is opt-in and follows deafen and moderator mutes for a host with a port', async () => {
  const { seat, join, heard } = call()
  await join()
  let watching = false
  const mic = {} as MediaStream
  const screen = {} as MediaStream
  seat.rtc.peer = name =>
    name === bob
      ? {
          stream: mic,
          screen,
          muted: false,
          camOn: false,
          screenOn: true,
          shareId: '1',
          picture: null,
        }
      : undefined
  seat.rtc.watchControl = () => ({
    watching,
    set: on => {
      watching = on
    },
  })
  expect(seat.audible().map(a => a.key)).toEqual(['mic:' + bob])
  watching = true
  expect(seat.audible().map(a => a.key)).toEqual(['mic:' + bob, 'screen:' + bob])
  seat.toggleDeafen()
  expect(seat.audible().map(a => a.muted)).toEqual([true, true])
  seat.setRights({ ...rights, screen: false })
  expect(seat.audible().map(a => a.key)).toEqual(['mic:' + bob])
  heard({ type: 'voice_muted', username: bob, server: 'club', channel_id: 12, muted: true })
  expect(seat.audible()).toHaveLength(0)
})

test('the hosted picker captures, replaces and releases screen and audio tracks on a remote seat', async () => {
  class Track extends EventTarget {
    stopped = false
    onended?: () => void
    constructor(readonly kind: 'video' | 'audio') {
      super()
    }
    stop() {
      this.stopped = true
    }
    getSettings() {
      return { displaySurface: 'browser' }
    }
  }
  class Stream {
    constructor(readonly tracks: Track[]) {}
    getAudioTracks() {
      return this.tracks.filter(t => t.kind === 'audio')
    }
    getVideoTracks() {
      return this.tracks.filter(t => t.kind === 'video')
    }
    getTracks() {
      return this.tracks
    }
  }
  const globals = globalThis as { navigator?: unknown; MediaStream?: unknown }
  own({ navigator: globals.navigator, MediaStream: globals.MediaStream }, saved =>
    Object.assign(globals, saved)
  )
  own(useShareOptions.getState(), saved => useShareOptions.setState(saved))
  useShareOptions.setState({ loaded: true, options: DEFAULT_SHARE_OPTIONS })
  const requested: MediaTrackConstraints[] = []
  const tracks: Track[][] = []
  globals.MediaStream = Stream
  globals.navigator = {
    mediaDevices: {
      getDisplayMedia: async ({ video }: { video: MediaTrackConstraints }) => {
        requested.push(video)
        const picked = [new Track('video'), new Track('audio')]
        tracks.push(picked)
        return new Stream(picked)
      },
    },
  }
  const { seat, account, join, sent } = call()
  account.store.setState({
    instance: { limits: { screen_share: { max_height: 480, max_fps: 15 } } } as NonNullable<
      ReturnType<typeof account.store.getState>['instance']
    >,
  })
  account.mic.capture = async () => ({
    stream: new Stream([new Track('audio')]) as unknown as MediaStream,
    stop: () => {},
  })
  seat.rtc.join = RtcManager.prototype.join.bind(seat.rtc)
  await join()
  const sharing: boolean[] = []
  own(
    client.calls.watchSharing(() => sharing.push(client.calls.sharingScreen())),
    stop => stop()
  )
  const pick = async () => {
    seat.chooseShare()
    const start = useShareSetup.getState().start!
    useShareSetup.setState({ start: null })
    start()
    await drain()
  }
  await pick()
  expect(requested[0]).toMatchObject({ height: { max: 480 }, frameRate: { max: 15 } })
  expect(seat.rtc.sharingAudio).toBe(true)
  expect(client.calls.sharingScreen()).toBe(true)
  expect(account.rtc.sharing).toBe(false)
  expect(sent.at(-1)).toMatchObject({ type: 'voice_audio', screen: true, camera: false })
  await pick()
  expect(sharing).toEqual([true])
  expect(tracks[0].every(t => t.stopped)).toBe(true)
  tracks[1][0].onended!()
  expect(client.calls.sharingScreen()).toBe(false)
  expect(sent.at(-1)).toMatchObject({ type: 'voice_audio', screen: false })
  expect(tracks[1].every(t => t.stopped)).toBe(true)
  await pick()
  seat.setRights({ ...rights, video: false })
  expect(client.calls.sharingScreen()).toBe(false)
  expect(tracks[2].every(t => t.stopped)).toBe(true)
  expect(seat.view.get().status).toBe('joined')
  seat.setRights(rights)
  await pick()
  seat.leave()
  expect(tracks[3].every(t => t.stopped)).toBe(true)
  expect(sharing).toEqual([true, false, true, false, true, false])
})
