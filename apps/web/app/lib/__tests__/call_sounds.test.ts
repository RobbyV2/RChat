import { expect, test } from 'bun:test'
import { CallPlayer } from '../call_samples'
import {
  callControl,
  canRing,
  ringWhileShown,
  saveSounds,
  soundPrefs,
  watchCallCues,
  watchCallSounds,
} from '../call_sounds'
import { CallGuard } from '../client/calls'
import { micGate } from '../mic_gate'
import { EMPTY_NOTIFY } from '../notify'
import { cell } from '../place/live'
import type { CallSession } from '../store_types'
import { DEFAULT_VOICE_INPUT } from '../voice_input'
import { WidgetConnection } from '../widget_connection'
import { drain } from './fixtures'
import { callSource } from './helpers/call_source'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { createPeerFixture, peerServerView } from './peer_fixture'
import { testAccount } from './test_account'

const incoming: CallSession = {
  from: 'bob',
  dmId: 1,
  dmUsers: ['alice', 'bob'],
  kind: 'rtc',
  state: 'ringing',
  video: false,
  since: null,
}

const contact = {
  id: 'c',
  room: 'room',
  peer: 'contact',
  dir: 'in',
  state: 'ringing',
  video: false,
  startedAt: 0,
  since: null,
} as const

const watch = () => {
  const calls = new CallGuard()
  const account = testAccount('alice')
  const heard: string[] = []
  const stop = watchCallCues(
    calls,
    (_, cue) => heard.push(cue),
    () => {}
  )
  own(stop, stop => stop())
  return { account, calls, heard, stop }
}

test('only a confirmed join and later membership changes cue sounds', async () => {
  const { calls, account, heard } = watch()
  const { store } = account
  const claim = await calls.request(callSource(account, 'voice'), () => {})
  const roster = (...users: string[]) => store.setState({ voiceUsers: { 3: users } })
  store.setState({ voice: { server: 'den', channelId: 3 } })
  roster('bob', 'cat')
  expect(heard).toEqual([])
  roster('alice', 'bob', 'cat')
  roster('cat', 'bob', 'alice')
  calls.expand(claim!)
  store.setState(s => ({ rtcTick: s.rtcTick + 1 }))
  expect(heard).toEqual(['join'])
  roster('alice', 'cat', 'bob', 'dora', 'ed')
  roster('alice', 'bob', 'dora', 'ed')
  roster('ed')
  claim?.release()
  roster('alice', 'bob')
  expect(heard).toEqual(['join', 'arrival', 'departure', 'leave'])
})

test('cancelled capture, suppressed arrivals and remounts never replay', async () => {
  const { calls, account, heard, stop } = watch()
  const { store } = account
  const source = callSource(account, 'voice')
  const first = await calls.request(source, () => {})
  first?.release()
  const claim = await calls.request(source, () => {})
  store.setState({ voice: { server: 'den', channelId: 3 }, voiceUsers: { 3: ['alice'] } })
  const deaf = (deafened: boolean) =>
    store.setState(s => ({ selfAudio: { ...s.selfAudio, deafened } }))
  deaf(true)
  store.setState({ voiceUsers: { 3: ['alice', 'bob'] } })
  deaf(false)
  store.setState({ notifyPrefs: { ...EMPTY_NOTIFY, servers: { den: { muteUntil: 'forever' } } } })
  store.setState({ voiceUsers: { 3: ['alice'] } })
  store.setState({ notifyPrefs: EMPTY_NOTIFY })
  stop()
  const off = watchCallCues(
    calls,
    (_, cue) => heard.push(cue),
    () => {}
  )
  claim?.release()
  off()
  expect(heard).toEqual(['join', 'leave'])
})

test('hosted and direct DM calls wait for answer and emit one end sound on release', async () => {
  const { calls, account, heard } = watch()
  for (const kind of ['rtc', 'p2p'] as const) {
    account.store.setState({ call: { ...incoming, kind } })
    const claim = await calls.request(callSource(account, 'dm'), () => {})
    const call = { ...incoming, kind, state: 'active' as const }
    account.store.setState({ call })
    account.store.setState({ call: { ...call, video: true } })
    claim?.release()
    account.store.setState({ call: null })
  }
  const peer = createPeerFixture(account, 'alice')
  peer.useP2p.setState({ call: contact })
  const claim = await calls.request(callSource(account, 'p2p-call', peer.localId), () => {})
  peer.useP2p.setState({ call: { ...contact, state: 'active' } })
  peer.useP2p.setState({ call: null })
  claim?.release()
  expect(heard).toEqual(['join', 'ended', 'join', 'ended', 'join', 'ended'])
})

test('a P2P room follows the claimed identity even if media or the roster is loading', async () => {
  const { calls, account, heard } = watch()
  const app = createPeerFixture(account, 'alice')
  let active = false
  app.callRtc.active = () => active
  const claim = await calls.request(callSource(account, 'p2p-voice', app.localId), () => {})
  const roster = (...users: string[]) => {
    const voice = { stage: users.map(ik => ({ ik, video: false, muted: false, deafened: false })) }
    app.useP2p.setState({
      me: 'me',
      voice: { room: 'room', ch: 'stage' },
      servers: { room: peerServerView('room', 'me', { voice }) },
    })
  }
  roster('me', 'bob')
  expect(heard).toEqual([])
  active = true
  roster('me', 'bob')
  roster('me', 'cat', 'bob')
  roster('me', 'bob')
  claim?.release()
  expect(heard).toEqual(['join', 'arrival', 'departure', 'leave'])
})

test('federated stages use the holder roster and mute state', async () => {
  const { calls, account, heard } = watch()
  const me = 'alice@host'
  const view = cell({ status: 'joining', users: [me], audio: { muted: true, deafened: false } })
  const claim = await calls.request(
    {
      ...callSource(account, 'voice'),
      remoteVoice: { me, view },
    },
    () => {}
  )
  view.set(s => ({ ...s, status: 'joined', users: [me, 'bob'] }))
  view.set(s => ({ ...s, users: [me] }))
  view.set(s => ({ ...s, users: [me, 'bob'], audio: { muted: true, deafened: true } }))
  view.set({ status: 'idle', users: [], audio: { muted: true, deafened: false } })
  claim?.release()
  expect(heard).toEqual(['join', 'departure'])
})

test('one sound per accepted local control, with no extra mute on deafen or automatic stage changes', async () => {
  testClock()
  const { account, calls, heard } = watch()
  const { store } = account
  const { toggleMute, toggleDeafen } = store.getState()
  const claim = await calls.request(callSource(account, 'voice'), () => {})
  store.setState({ voice: { server: 'den', channelId: 3 }, voiceUsers: { 3: ['alice'] } })
  toggleMute()
  toggleDeafen()
  callControl(account, 'playback-on')
  toggleDeafen()
  expect(store.getState().selfAudio.muted).toBe(true)
  toggleMute()
  callControl(account, 'playback-off')
  callControl(account, 'playback-on')
  toggleDeafen()
  toggleMute()
  store.getState().applyWsEvent({
    type: 'voice_stage',
    server: 'den',
    channel_id: 3,
    stage: {
      live: true,
      mode: 'stage',
      topic: null,
      event_id: null,
      speakers: [],
      hands: [],
      muted: [],
      spotlight: [],
    },
  })
  expect(store.getState().selfAudio.muted).toBe(true)
  toggleMute()
  claim?.release()
  toggleDeafen()
  expect(heard).toEqual([
    'join',
    'mute',
    'deafen',
    'undeafen',
    'unmute',
    'playback-off',
    'playback-on',
    'deafen',
    'unmute',
    'leave',
  ])
})

test('hosted and direct calls, P2P DMs and room controls follow only the current account', async () => {
  const { account, calls, heard } = watch()
  const other = testAccount('bob')
  const app = createPeerFixture(account, 'alice')
  app.callRtc.active = () => true
  for (const kind of ['rtc', 'p2p', 'p2p-call', 'p2p-voice'] as const) {
    const source = callSource(account, kind === 'rtc' || kind === 'p2p' ? 'dm' : kind, app.localId)
    const claim = await calls.request(source, () => {})
    if (kind === 'p2p-call') app.useP2p.setState({ call: { ...contact, state: 'active' } })
    else if (kind === 'p2p-voice') {
      const voice = { stage: [{ ik: 'me', video: false, muted: false, deafened: false }] }
      app.useP2p.setState({
        me: 'me',
        voice: { room: 'room', ch: 'stage' },
        servers: { room: peerServerView('room', 'me', { voice }) },
      })
    } else account.store.setState({ call: { ...incoming, kind, state: 'active' } })
    other.store.getState().toggleDeafen()
    const { toggleMute, toggleDeafen } = account.store.getState()
    toggleMute()
    toggleMute()
    toggleDeafen()
    toggleDeafen()
    claim?.release()
    account.store.setState({ call: null })
    expect(heard.splice(0)).toEqual([
      'join',
      'mute',
      'unmute',
      'deafen',
      'undeafen',
      kind === 'p2p-voice' ? 'leave' : 'ended',
    ])
  }
})

test('push-to-mute follows the first and last key, ignores closed mics and never duplicates push-to-talk', async () => {
  const { account, calls, heard } = watch()
  own(micGate.settings(), previous => micGate.configure(previous))
  micGate.configure(DEFAULT_VOICE_INPUT)
  const claim = await calls.request(callSource(account, 'dm'), () => {})
  account.store.setState({ call: { ...incoming, state: 'active' } })
  micGate.press('mute', 'a')
  micGate.press('mute', 'b')
  micGate.release('mute', 'b')
  micGate.release('mute', 'a')
  account.store.getState().toggleMute()
  micGate.press('mute', 'a')
  micGate.releaseAll()
  account.store.getState().toggleMute()
  account.rtc.muted = true
  micGate.press('mute', 'a')
  micGate.release('mute', 'a')
  account.rtc.muted = false
  micGate.configure({ ...DEFAULT_VOICE_INPUT, mode: 'ptt', sounds: true })
  micGate.press('talk', 'a')
  micGate.releaseAll()
  claim?.release()
  expect(heard).toEqual(['join', 'mute', 'unmute', 'mute', 'unmute', 'ended'])
})

test('incoming sounds respect the recipient, alert tab, mute, quiet hours, P2P and acceptance', async () => {
  testClock(Date.UTC(2026, 1, 1, 1, 30))
  const account = testAccount('alice')
  const host = () => canRing(account, null, null)
  const peer = createPeerFixture(account, 'alice')
  account.store.setState({ call: incoming })
  expect(host()).toBe(false)
  account.deliveryLock.holds = () => true
  expect(host()).toBe(true)
  for (const patch of [
    { dms: { 1: { muteUntil: 'forever' as const } } },
    { kinds: { calls: false as const } },
    { quietHours: { start: 60, end: 120, zone: 'UTC' } },
  ]) {
    account.store.setState({ notifyPrefs: { ...EMPTY_NOTIFY, ...patch } })
    expect(host()).toBe(false)
  }
  account.store.setState({ notifyPrefs: EMPTY_NOTIFY, call: { ...incoming, from: 'alice' } })
  expect(host()).toBe(false)
  account.store.setState({ call: incoming })
  const claim = await new CallGuard().request(callSource(account, 'dm'), () => {})
  expect(canRing(account, null, claim)).toBe(false)
  claim?.release()
  account.store.setState({ call: null })
  peer.useP2p.setState({ call: contact })
  expect(canRing(account, peer, null)).toBe(true)
  peer.useP2p.setState({ callQuiet: true })
  expect(canRing(account, peer, null)).toBe(false)
  peer.useP2p.setState({ callQuiet: false, callAccepting: true })
  expect(canRing(account, peer, null)).toBe(false)
})

function playback() {
  const clock = testClock()
  const account = testAccount('alice')
  const globals = globalThis as unknown as Record<string, unknown>
  const page = new EventTarget()
  const playing = new Set<Player>()
  const heard: string[] = []
  let blocked = false
  class Player {
    src = ''
    loop = false
    volume = 1
    onplaying?: () => void
    removeAttribute() {
      this.src = ''
    }
    pause() {
      playing.delete(this)
    }
    async play() {
      if (blocked) throw new DOMException('gesture needed', 'NotAllowedError')
      this.onplaying?.()
      playing.add(this)
      heard.push(this.src)
    }
  }
  own({ Audio: globals.Audio, window: globals.window }, saved => {
    Object.assign(globals, saved)
  })
  Object.assign(globals, { window: page, Audio: Player })
  return {
    clock,
    account,
    page,
    playing,
    heard,
    block: (b: boolean) => {
      blocked = b
    },
  }
}

test('overlapping cards share a loop. Volume changes keep its position. Ignoring the last card stops it', () => {
  const { account, playing, heard } = playback()
  account.deliveryLock.holds = () => true
  account.store.setState({ call: incoming })
  own(soundPrefs.get(), original => soundPrefs.set(original))
  const stop = own(watchCallSounds(new CallGuard()), off => off())
  const first = own(ringWhileShown(account, null), off => off())
  const second = own(ringWhileShown(account, null), off => off())
  soundPrefs.set(p => ({ ...p, volume: 41 }))
  expect([...playing].map(p => [p.loop, p.volume])).toEqual([[true, 0.41]])
  expect(heard).toEqual(['/sounds/call/incoming.mp3'])
  second()
  expect(playing.size).toBe(1)
  first()
  expect(playing.size).toBe(0)
  stop()
})

test('a blocked ringtone resumes on gesture only while ringing, one-shot cues never replay', async () => {
  const { page, block, account, heard, playing } = playback()
  const player = new CallPlayer(account.voiceDevices)
  block(true)
  player.play('join', 100)
  await drain()
  player.play('incoming', 100, true)
  await drain()
  player.close()
  block(false)
  page.dispatchEvent(new Event('click'))
  expect(heard).toEqual([])
  block(true)
  player.play('incoming', 100, true)
  await drain()
  block(false)
  page.dispatchEvent(new Event('keydown'))
  expect(heard).toEqual(['/sounds/call/incoming.mp3'])
  page.dispatchEvent(new Event('pagehide'))
  expect(playing.size).toBe(0)
})

test('mic and listening feedback follow the call preference, volume, quiet hours and place mute', async () => {
  const { account, clock, heard, playing } = playback()
  const calls = new CallGuard()
  own(soundPrefs.get(), original => soundPrefs.set(original))
  own(watchCallSounds(calls), stop => stop())
  const claim = await calls.request(callSource(account, 'dm'), () => {})
  account.store.setState({ call: { ...incoming, state: 'active' } })
  soundPrefs.set(p => ({ ...p, volume: 37 }))
  const { toggleMute, toggleDeafen } = account.store.getState()
  toggleMute()
  expect([...playing].map(p => [p.src, p.volume])).toEqual([['/sounds/call/mute.mp3', 0.37]])
  toggleDeafen()
  expect([...playing].map(p => p.src)).toEqual(['/sounds/call/deafen.mp3'])
  toggleDeafen()
  soundPrefs.set(p => ({ ...p, calls: false }))
  expect(playing.size).toBe(0)
  toggleMute()
  soundPrefs.set(p => ({ ...p, calls: true, volume: 0 }))
  toggleMute()
  soundPrefs.set(p => ({ ...p, volume: 80 }))
  account.store.setState({ notifyPrefs: { ...EMPTY_NOTIFY, dms: { 1: { muteUntil: 'forever' } } } })
  toggleMute()
  clock.set(Date.UTC(2026, 1, 1, 1, 30))
  account.store.setState({
    notifyPrefs: { ...EMPTY_NOTIFY, quietHours: { start: 60, end: 120, zone: 'UTC' } },
  })
  toggleDeafen()
  toggleDeafen()
  claim?.release()
  expect(heard).toEqual(
    ['join', 'mute', 'deafen', 'undeafen'].map(s => '/sounds/call/' + s + '.mp3')
  )
})

test('published-room guest controls mute locally and stop playing when the seat closes', () => {
  const { account, heard, playing } = playback()
  own(soundPrefs.get(), original => soundPrefs.set(original))
  const seat = account.roomVoice
  seat.view.setState({ inVoice: true, at: { publication: 'park', ch: 'voice' } })
  seat.toggleMute()
  seat.toggleMute()
  seat.view.setState({ hushed: true })
  seat.toggleMute()
  expect(heard).toEqual(['/sounds/call/mute.mp3', '/sounds/call/unmute.mp3'])
  seat.lost()
  expect(playing.size).toBe(0)
})

test('widget mic buttons and shortcuts respect the device volume and staff mutes', () => {
  const { page, heard, playing } = playback()
  const globals = globalThis as unknown as Record<string, unknown>
  const location = new URL('https://frame.example/widget/')
  own(globals.location, previous => {
    globals.location = previous
  })
  Object.assign(page, { parent: page, location })
  globals.location = location
  const key = 'rchat_call_sounds'
  own(localStorage.getItem(key), value =>
    value === null ? localStorage.removeItem(key) : localStorage.setItem(key, value)
  )
  own(soundPrefs.get(), old => soundPrefs.set(old))
  const widget = own(new WidgetConnection('a'.repeat(32), () => {}), w => w.destroy())
  widget.name = 'guest'
  widget.inVoice = true
  saveSounds({ calls: true, volume: 35 })
  widget.mute()
  expect([...playing].map(p => p.volume)).toEqual([0.35])
  widget.voiceAction('toggleMute')
  widget.silenced = ['guest']
  widget.mute()
  widget.silenced = []
  saveSounds({ calls: false })
  widget.mute()
  expect(heard).toEqual(['/sounds/call/mute.mp3', '/sounds/call/unmute.mp3'])
  expect(playing.size).toBe(0)
})

test('rapid joins share a cue, settings apply immediately and ending the watcher releases audio', async () => {
  const { account, clock, heard, playing } = playback()
  const calls = new CallGuard()
  own(soundPrefs.get(), original => soundPrefs.set(original))
  const stop = own(watchCallSounds(calls), off => off())
  const claim = await calls.request(callSource(account, 'voice'), () => {})
  const roster = (...users: string[]) =>
    account.store.setState({ voiceUsers: { 3: ['alice', ...users] } })
  account.store.setState({ voice: { server: 'den', channelId: 3 } })
  roster('bob')
  clock.advance(1200)
  roster('bob', 'cat')
  roster('bob', 'cat', 'dora')
  expect(heard).toEqual(['/sounds/call/join.mp3', '/sounds/call/arrival.mp3'])
  soundPrefs.set(p => ({ ...p, people: false }))
  expect(playing.size).toBe(0)
  clock.advance(1200)
  roster('bob')
  claim?.release()
  expect(heard).toHaveLength(3)
  expect(heard.at(-1)).toBe('/sounds/call/leave.mp3')
  expect(playing.size).toBe(1)
  stop()
  expect(playing.size).toBe(0)
})

test('quiet hours starting mid-ring silence it, even with no new signaling', () => {
  const { account, clock, playing } = playback()
  clock.set(Date.UTC(2026, 1, 1, 1, 59, 59))
  account.deliveryLock.holds = () => true
  account.store.setState({
    call: incoming,
    notifyPrefs: { ...EMPTY_NOTIFY, quietHours: { start: 120, end: 240, zone: 'UTC' } },
  })
  own(soundPrefs.get(), original => soundPrefs.set(original))
  own(watchCallSounds(new CallGuard()), off => off())
  own(ringWhileShown(account, null), off => off())
  expect(playing.size).toBe(1)
  clock.advance(1000)
  expect(playing.size).toBe(0)
})
