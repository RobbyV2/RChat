import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { callCaptions } from '../../components/transcription/live'
import { CallBanner, VoiceDock, VoiceGrid } from '../../components/voice_grid'
import { client } from '../client/client'
import { AccountProvider } from '../client/react'
import { call } from '../place/call'
import { featureAt, isUnsupported } from '../place/feature'
import { HostedServer, type PlaceKind } from '../place/place'
import { RemoteVoiceSeat } from '../remote/voice'
import { captionFeed, remoteCaptionFeed } from '../transcription/live_call'
import { serverDetail, textChannel } from './fixtures'
import { own } from './helpers/fixture'
import { contractWorld, PLACE_KINDS } from './helpers/place_contract'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { testAccount } from './test_account'

function voice() {
  return {
    stream: {} as MediaStream,
    screen: null,
    camOn: false,
    screenOn: false,
    shareId: null,
    picture: null,
    muted: false,
  }
}

async function join(kind: PlaceKind) {
  const { ann, bob, room, server, dmId } = contractWorld(kind)
  const { account, place, app } = ann
  const { store } = account
  store.setState(s => ({ selfAudio: { ...s.selfAudio, muted: true } }))
  if (kind === 'hostedServer')
    store.setState({
      servers: {
        [server]: serverDetail(server, { channels: [{ ...textChannel(1), kind: 'voice' }] }),
      },
      voice: { server, channelId: 1 },
      voiceUsers: { 1: [ann.name, bob.name] },
    })
  if (kind === 'hostedDm')
    store.setState({
      call: {
        dmId,
        dmUsers: [ann.name, bob.name],
        from: ann.name,
        kind: 'rtc',
        state: 'active',
        video: false,
        since: 1,
      },
    })
  if (kind === 'p2pRoom')
    app!.useP2p.setState({
      voice: { room, ch: 'v' },
      servers: {
        [room]: peerServerView(room, ann.name, {
          channels: [{ ...peerChannelView('v', 'Voice', 'voice'), perms: 2n ** 40n - 1n }],
          voice: {
            v: [ann.name, bob.name].map(ik => ({
              ik,
              muted: false,
              deafened: false,
              video: false,
            })),
          },
        }),
      },
    })
  if (kind === 'p2pDm')
    app!.useP2p.setState({
      call: {
        id: 'id',
        room,
        peer: bob.name,
        dir: 'in',
        state: 'active',
        video: false,
        startedAt: 1,
        since: 1,
      },
    })
  const rtc = app?.callRtc ?? account.rtc
  const peer = voice()
  const source = { who: bob.name, stream: peer.stream }
  rtc.active = () => true
  rtc.peer = who => (who === bob.name ? peer : undefined)
  rtc.remoteStreams = () => [[bob.name, peer.stream]]
  const here = featureAt(call, place)
  if (isUnsupported(here)) throw new Error(here.line)
  const claim = own((await client.calls.request({ place }, () => {}))!, claim => claim.release())
  const feed = captionFeed(claim, here)!
  return { store, claim, feed, source, peer, ann, bob, room }
}

for (const kind of PLACE_KINDS) {
  test(`captions in ${kind} only hear the current remote voice, including when my own mic is off`, async () => {
    const { store, claim, feed, source, peer, ann } = await join(kind)
    expect(feed.allowed(source)).toBe(true)
    expect(feed.allowed({ ...source, who: ann.name })).toBe(false)
    expect(feed.allowed({ ...source, who: source.who + ':screen' })).toBe(false)
    expect(feed.allowed({ ...source, stream: {} as MediaStream })).toBe(false)
    peer.muted = true
    expect(feed.allowed(source)).toBe(false)
    peer.muted = false
    store.setState(s => ({ selfAudio: { ...s.selfAudio, deafened: true } }))
    expect(feed.allowed(source)).toBe(false)
    store.setState(s => ({ selfAudio: { ...s.selfAudio, deafened: false } }))
    expect(feed.allowed(source)).toBe(true)
    claim.release()
    expect(feed.allowed(source)).toBe(false)
  })
}

test('direct DM captions wait for answer and respect the direct peer mute', async () => {
  const { store, ann, feed, source } = await join('hostedDm')
  const { files } = ann.account
  files.mediaActive = () => true
  files.remote = source.stream
  const call = { ...store.getState().call!, kind: 'p2p' as const }
  store.setState({ call: { ...call, state: 'ringing' } })
  expect(feed.allowed(source)).toBe(false)
  store.setState({ call })
  expect(feed.allowed(source)).toBe(true)
  files.remoteMuted = true
  expect(feed.allowed(source)).toBe(false)
  files.remote = null
})

test('a listener sees live captions only from the stage floor and only while a member', async () => {
  const { store, feed, source } = await join('hostedServer')
  const stage = {
    live: true,
    mode: 'stage',
    hands: [],
    speakers: ['bob'],
    muted: [],
    spotlight: [],
    topic: null,
    event_id: null,
  }
  store.setState({ voiceStage: { 1: stage } })
  expect(feed.allowed(source)).toBe(true)
  store.setState({ voiceStage: { 1: { ...stage, speakers: [] } } })
  expect(feed.allowed(source)).toBe(false)
  store.setState({ voiceStage: { 1: stage }, voiceHushed: { 1: ['bob'] } })
  expect(feed.allowed(source)).toBe(false)
  store.setState({ voiceHushed: {}, voiceMuted: { 1: ['bob'] } })
  expect(feed.allowed(source)).toBe(false)
  store.setState({ voiceMuted: {}, voiceAudio: { 1: { bob: { muted: true, deafened: false } } } })
  expect(feed.allowed(source)).toBe(false)
  store.setState({ voiceAudio: {}, voiceUsers: { 1: ['bob'] } })
  expect(feed.allowed(source)).toBe(false)
})

test('a P2P voice timeout immediately excludes the affected participant', async () => {
  const { ann, room, source, feed } = await join('p2pRoom')
  const peer = ann.app!.useP2p
  const server = peer.getState().servers[room]
  const member = { ik: source.who, timeoutUntil: ann.account.time.now() + 1000 }
  peer.setState({ servers: { [room]: { ...server, members: [member as never] } } })
  expect(feed.allowed(source)).toBe(false)
})

test('the stage and dock each have a CC control and share playback, with fresh consent on rejoin', async () => {
  const { ann, claim, store, feed, source } = await join('hostedServer')
  const { view, id } = callCaptions(claim)
  Object.assign(store.getInitialState(), store.getState())
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <CallBanner />
        <VoiceGrid place={ann.place} channel="1" />
        <VoiceDock />
      </AccountProvider>
    )
  const initial = render()
  expect(initial.match(/aria-label="Turn on live captions"/g)).toHaveLength(2)
  expect(initial.match(/data-remote-audio/g)).toHaveLength(1)
  expect(initial).not.toContain('aria-label="Live captions"')
  Object.assign(view.getInitialState(), {
    active: true,
    stages: 1,
    line: { speaker: feed.speaker(source.who), text: '<not a tag>' },
  })
  const active = render()
  expect(active.match(/aria-label="Turn off live captions"/g)).toHaveLength(2)
  expect(active.match(/aria-label="Live captions"/g)).toHaveLength(1)
  expect(active).toContain('&lt;not a tag&gt;')
  claim.release()
  const next = own((await client.calls.request({ place: ann.place }, () => {}))!, call =>
    call.release()
  )
  expect(callCaptions(next).id).not.toBe(id)
  expect(callCaptions(next).view.getState().active).toBe(false)
  expect(render()).not.toContain('&lt;not a tag&gt;')
})

test('federated captions follow the holder roster, qualified names, mic source and moderation', async () => {
  const account = testAccount('listener')
  const host = 'holder.example:8443'
  const seat = own(
    new RemoteVoiceSeat(
      account,
      { host, channel: 5, server: 'hall' },
      {
        watch: () => () => {},
        send: () => {},
      }
    ),
    seat => seat.dispose()
  )
  const who = 'speaker@third.example:9443'
  const peer = voice()
  seat.rtc.peer = key => (key === who ? peer : undefined)
  const users = [seat.me, who]
  seat.view.set(s => ({ ...s, users, status: 'joined' }))
  const claim = own(
    (await client.calls.request(
      {
        place: HostedServer.open(account, 'hall'),
        remoteVoice: { me: seat.me, view: seat.view },
      },
      () => {}
    ))!,
    claim => claim.release()
  )
  const feed = remoteCaptionFeed(claim, seat, host)!
  const source = { who: 'mic:' + who, stream: peer.stream }
  expect(feed.allowed(source)).toBe(true)
  expect(feed.allowed({ ...source, who: 'screen:' + who })).toBe(false)
  seat.rtc.heardMuted = () => true
  expect(feed.allowed(source)).toBe(false)
  seat.rtc.heardMuted = () => false
  seat.view.set(s => ({ ...s, users: [seat.me] }))
  expect(feed.allowed(source)).toBe(false)
  seat.view.set(s => ({ ...s, users, audio: { ...s.audio, deafened: true } }))
  expect(feed.allowed(source)).toBe(false)
})
