import { expect, test } from 'bun:test'
import { CallPlayer } from '../call_samples'
import { canRing, ringWhileShown, soundPrefs, watchCallCues, watchCallSounds } from '../call_sounds'
import { CallGuard } from '../client/calls'
import { EMPTY_NOTIFY } from '../notify'
import { cell } from '../place/live'
import type { CallSession } from '../store_types'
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
  const view = cell({ status: 'joining', users: [me], audio: { deafened: false } })
  const claim = await calls.request(
    {
      ...callSource(account, 'voice'),
      remoteVoice: { me, view },
    },
    () => {}
  )
  view.set(s => ({ ...s, status: 'joined', users: [me, 'bob'] }))
  view.set(s => ({ ...s, users: [me] }))
  view.set(s => ({ ...s, users: [me, 'bob'], audio: { deafened: true } }))
  view.set({ status: 'idle', users: [], audio: { deafened: false } })
  claim?.release()
  expect(heard).toEqual(['join', 'departure'])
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
