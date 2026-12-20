import { afterEach, describe, expect, test } from 'bun:test'
import {
  bestQuality,
  LAYERS_EVERY_MS,
  readSfuFrame,
  readStream,
  SfuClient,
  sfuLink,
  SIMULCAST,
  type SfuEvents,
  type SocketLike,
} from '../sfu/client'
import { drain } from './fixtures'
import { testClock } from './helpers/test_clock'

class FakeSocket implements SocketLike {
  sent: Record<string, unknown>[] = []
  closed = false
  onopen: (() => void) | null = null
  onmessage: ((e: { data: unknown }) => void) | null = null
  onclose: (() => void) | null = null
  send(data: string) {
    this.sent.push(JSON.parse(data) as Record<string, unknown>)
  }
  close() {
    this.closed = true
  }
  server(frame: Record<string, unknown>) {
    this.onmessage?.({ data: JSON.stringify(frame) })
  }
}

class FakeTrack {
  stopped = false
  constructor(public kind = 'audio') {}
  stop() {
    this.stopped = true
  }
}

class FakePeer {
  closed = false
  local: RTCSessionDescriptionInit | null = null
  remote: RTCSessionDescriptionInit[] = []
  receivers: { track: FakeTrack }[] = []
  screenReceiver?: { track: FakeTrack }
  senders: { track: FakeTrack | null; replaceTrack(t: FakeTrack | null): Promise<void> }[] = []
  encodings: unknown[] = []
  get sender() {
    return this.senders[0]
  }
  directions: string[] = []
  ontrack: ((e: unknown) => void) | null = null
  onconnectionstatechange: (() => void) | null = null
  signalingState = 'stable'
  connectionState = 'new'
  get localDescription() {
    return this.local
  }
  addTransceiver(kind: string, init: { direction: string; sendEncodings?: unknown }) {
    this.directions.push(`${kind}:${init.direction}`)
    this.encodings.push(init.sendEncodings ?? null)
    const sender = {
      track: null as FakeTrack | null,
      replaceTrack: async (t: FakeTrack | null) => {
        sender.track = t
      },
    }
    this.senders.push(sender)
    const receiver = { track: new FakeTrack(kind) }
    if (init.direction === 'recvonly') this.receivers.push(receiver)
    if (init.direction === 'sendrecv') this.screenReceiver = receiver
    return { sender, mid: String(this.senders.length), receiver, stop: () => receiver.track.stop() }
  }
  async createOffer() {
    return { type: 'offer', sdp: 'client offer' }
  }
  async createAnswer() {
    return { type: 'answer', sdp: `answer ${this.remote.length}` }
  }
  async setLocalDescription(d: RTCSessionDescriptionInit) {
    this.signalingState = d.type === 'offer' ? 'have-local-offer' : 'stable'
    this.local = d
  }
  async setRemoteDescription(d: RTCSessionDescriptionInit) {
    this.signalingState = d.type === 'offer' ? 'have-remote-offer' : 'stable'
    this.remote.push(d)
  }
  getReceivers() {
    return this.receivers
  }
  close() {
    this.closed = true
  }
  track(stream: string, kind = 'audio') {
    const track = new FakeTrack(kind)
    this.receivers.push({ track })
    this.ontrack?.({ receiver: {}, track, streams: [{ id: stream }] })
    return track
  }
}

const clients = new Set<SfuClient>()
afterEach(() => {
  for (const client of clients) client.leave()
  clients.clear()
})

const setup = () => {
  const socket = new FakeSocket()
  const peer = new FakePeer()
  peer.connectionState = 'connected'
  const client = new SfuClient({
    socket: () => socket,
    peer: () => peer as unknown as RTCPeerConnection,
  })
  clients.add(client)
  return { socket, peer, client }
}

const target = { kind: 'voice', channel_id: 7 } as const

describe('SfuClient', () => {
  test('joins with an offer, answers the server, and leave ends every track', async () => {
    const { socket, peer, client } = setup()
    const joined = client.join(target)
    socket.onopen?.()
    await drain()
    socket.server({ type: 'joined', sid: 4, sdp: 'server answer', extra: true })
    await joined
    expect(peer.directions).toEqual(['audio:sendonly', 'video:sendonly', 'video:sendrecv'])
    expect(peer.encodings).toEqual([null, SIMULCAST, null])
    expect(socket.sent).toEqual([
      { type: 'join', target, sdp: 'client offer', subscriptions: true },
    ])
    expect(client.sid).toBe('4')
    expect(peer.remote).toEqual([{ type: 'answer', sdp: 'server answer' }])
    const mic = new FakeTrack()
    await client.publish(mic as unknown as MediaStreamTrack)
    expect(peer.sender.track).toBe(mic)
    socket.server({ type: 'offer', sdp: 'server offer' })
    await drain()
    expect(socket.sent.at(-1)).toEqual({ type: 'answer', sdp: 'answer 2' })
    const heard: string[] = []
    client.onTrack(from => heard.push(from))
    const screen = peer.screenReceiver!
    peer.ontrack?.({ receiver: screen, track: screen.track, streams: [{ id: '9-screen' }] })
    expect(heard).toEqual([])
    const theirs = peer.track('9')
    expect(heard).toEqual(['9'])
    client.leave()
    expect(socket.sent.at(-1)).toEqual({ type: 'leave' })
    expect([mic.stopped, theirs.stopped, peer.closed, socket.closed]).toEqual([
      true,
      true,
      true,
      true,
    ])
  })

  test('a speaker change waits for the outstanding offer and gives the next speaker a fresh receiver', async () => {
    const { socket, peer, client } = setup()
    const joined = client.join(target)
    socket.onopen?.()
    await drain()
    socket.server({ type: 'joined', sid: 1, sdp: 'a' })
    await joined
    const select = (sid: number) =>
      socket.server({ type: 'subscriptions', tracks: [{ sid, track: '0', source: 'audio' }] })
    select(2)
    await drain()
    expect(socket.sent.at(-1)?.bindings).toEqual([{ sid: 2, track: '0', mid: '4' }])
    const first = peer.receivers[0]
    const heard: string[] = []
    client.onTrack(from => heard.push(from))
    peer.ontrack?.({ receiver: first, track: first.track, streams: [] })
    select(3)
    select(4)
    await drain()
    expect(first.track.stopped).toBe(false)
    socket.server({ type: 'answer', sdp: 'a' })
    await drain()
    expect(first.track.stopped).toBe(true)
    expect(socket.sent.at(-1)?.bindings).toEqual([{ sid: 4, track: '0', mid: '5' }])
    const second = peer.receivers[1]
    peer.ontrack?.({ receiver: second, track: second.track, streams: [] })
    expect(heard).toEqual(['2', '4'])
    client.leave()
  })

  test('a share has its own audio sender and only the selected receivers retire', async () => {
    const { socket, peer, client } = setup()
    const log: string[] = []
    const link = sfuLink(client, target, {
      peer: (user, selected) => log.push(`peer ${user} ${selected}`),
      track: (user, _t, source) => log.push(`track ${user} ${source}`),
      retire: (user, _t, source) => log.push(`retire ${user} ${source}`),
      gone: user => log.push(`gone ${user}`),
      ended: () => {},
    })
    const joined = link.join(new FakeTrack() as unknown as MediaStreamTrack)
    socket.onopen?.()
    await drain()
    socket.server({ type: 'joined', sid: 1, sdp: 'a', subscriptions: true })
    socket.server({ type: 'peer', sid: 2, user: 'bo', subscriptions: true })
    const mic = { sid: 2, track: '0', source: 'audio' }
    const share = { sid: 2, track: '3', source: 'screen_audio' }
    socket.server({ type: 'subscriptions', tracks: [mic, share] })
    await joined
    expect(peer.directions.slice(3)).toEqual(['audio:sendonly', 'audio:recvonly', 'audio:recvonly'])
    const sound = new FakeTrack()
    await link.send('screen_audio', sound as unknown as MediaStreamTrack)
    expect(peer.senders[3].track).toBe(sound)
    for (const receiver of peer.receivers)
      peer.ontrack?.({ receiver, track: receiver.track, streams: [] })
    socket.server({ type: 'answer', sdp: 'a' })
    socket.server({ type: 'subscriptions', tracks: [mic] })
    await drain()
    expect(log).toEqual([
      'peer bo true',
      'track bo audio',
      'track bo screen_audio',
      'retire bo screen_audio',
    ])
    expect(peer.receivers[0].track.stopped).toBe(false)
    expect(peer.receivers[1].track.stopped).toBe(true)
    socket.server({ type: 'gone', sid: 2 })
    expect(log.at(-1)).toBe('gone bo')
    link.leave()
    expect(sound.stopped).toBe(true)
  })

  test('a refusal before joining rejects the join', async () => {
    const { socket, client } = setup()
    const joined = client.join(target)
    socket.onopen?.()
    await drain()
    socket.server({ type: 'error', message: 'Not found' })
    const refused = await joined.then(
      () => null,
      (e: unknown) => (e instanceof Error ? e.message : null)
    )
    expect(refused).toBe('Not found')
  })

  test('the link names tracks by peer frames and ends on a full server or a closed socket', async () => {
    for (const end of ['full', 'close'] as const) {
      const { socket, peer, client } = setup()
      const got: string[] = []
      const events: SfuEvents = {
        track: user => got.push(`track ${user}`),
        gone: user => got.push(`gone ${user}`),
        ended: () => got.push('ended'),
      }
      const link = sfuLink(client, target, events)
      const joined = link.join(new FakeTrack() as unknown as MediaStreamTrack)
      socket.onopen?.()
      await drain()
      socket.server({ type: 'joined', sid: 1, sdp: 'a' })
      await joined
      peer.track('2')
      socket.server({ type: 'peer', sid: 2, user: 'bo' })
      socket.server({ type: 'peer', sid: 3, user: 'cy' })
      peer.track('3')
      socket.server({ type: 'gone', sid: 2 })
      socket.server({ type: 'error', message: 'Not this one' })
      expect(got).toEqual(['track bo', 'track cy', 'gone bo'])
      if (end === 'full')
        socket.server({
          type: 'error',
          message: 'The media server is full',
          reason: { kind: 'capacity', control: 'sfu_max_streams' },
        })
      else socket.onclose?.()
      expect(got.at(-1)).toBe('ended')
      expect(peer.closed).toBe(true)
    }
  })

  test('frames are read at the edge and unknown ones are ignored', () => {
    expect(readSfuFrame('{"type":"later","x":1}')).toBeNull()
    expect(readSfuFrame('not json')).toBeNull()
    expect(readSfuFrame('{"type":"peer","sid":"2","user":"bo"}')).toBeNull()
    expect(readSfuFrame('{"type":"peer","sid":2,"user":null}')).toEqual({
      type: 'peer',
      sid: 2,
      user: null,
    })
  })

  test('a subscription list is bounded and each publication has one source', () => {
    const frame = (tracks: unknown[]) =>
      readSfuFrame(JSON.stringify({ type: 'subscriptions', tracks }))
    const track = { sid: 1, track: '0', source: 'audio' }
    expect(frame([track, { ...track, source: 'screen_audio' }])).toBeNull()
    expect(frame([{ ...track, source: 'other' }])).toBeNull()
    const many = Array.from({ length: 521 }, (_, i) => ({ ...track, sid: i + 1 }))
    expect(frame(many)).toBeNull()
    expect(frame([{ ...track, source: 'screen_audio' }])?.type).toBe('subscriptions')
  })

  test('camera and screen go out on their own senders, and come in named by source', async () => {
    const { socket, peer, client } = setup()
    const got: string[] = []
    const events: SfuEvents = {
      track: (user, _t, source) => got.push(`${user} ${source}`),
      gone: user => got.push(`gone ${user}`),
      ended: () => got.push('ended'),
    }
    const link = sfuLink(client, target, events)
    const joined = link.join(new FakeTrack() as unknown as MediaStreamTrack)
    socket.onopen?.()
    await drain()
    socket.server({ type: 'joined', sid: 1, sdp: 'a' })
    await joined
    const cam = new FakeTrack('video')
    await link.send('camera', cam as unknown as MediaStreamTrack)
    expect(peer.senders[1].track).toBe(cam)
    const cam2 = new FakeTrack('video')
    await link.send('camera', cam2 as unknown as MediaStreamTrack)
    expect(cam.stopped).toBe(true)
    await link.send('screen', null)
    expect(peer.senders[2].track).toBeNull()
    const screen = new FakeTrack('video')
    const tuned: unknown[] = []
    await link.send('screen', screen as unknown as MediaStreamTrack, async sender => {
      tuned.push(sender)
    })
    expect(tuned).toEqual([peer.senders[2]])
    expect(peer.senders[2].track).toBe(screen)
    socket.server({ type: 'peer', sid: 2, user: 'bo' })
    peer.track('2', 'video')
    peer.track('2-screen', 'video')
    peer.track('2', 'audio')
    peer.track('2-later', 'video')
    expect(got).toEqual(['bo camera', 'bo screen', 'bo audio'])
    link.leave()
    expect(cam2.stopped).toBe(true)
  })

  test('a forwarded track is named by its stream', () => {
    expect(readStream('audio', '2')).toEqual({ sid: '2', source: 'audio' })
    expect(readStream('video', '2')).toEqual({ sid: '2', source: 'camera' })
    expect(readStream('video', '2-screen')).toEqual({ sid: '2', source: 'screen' })
    expect(readStream('audio', '2-screen')).toEqual({ sid: '2', source: 'screen_audio' })
    for (const other of ['2-later', '2-screen-x', 'bo', '', '-screen'])
      expect(readStream('video', other)).toBeNull()
  })

  test('the best of some wishes is the highest layer, and nothing when all are off', () => {
    expect(bestQuality(['l', undefined, 'h', 'm'])).toBe('h')
    expect(bestQuality(['off', 'l'])).toBe('l')
    expect(bestQuality(['off', undefined])).toBeNull()
    expect(bestQuality([])).toBeNull()
  })

  test('the link asks only for the video shown, in the server ids, when it changes', async () => {
    const clock = testClock()
    const { socket, client } = setup()
    const events: SfuEvents = { track: () => {}, gone: () => {}, ended: () => {} }
    const link = sfuLink(client, target, events)
    const layers = () => socket.sent.filter(f => f.type === 'layers')
    link.show({ cameras: new Map([['bo', 'm']]), screens: new Set() })
    const joined = link.join(new FakeTrack() as unknown as MediaStreamTrack)
    socket.onopen?.()
    await drain()
    const beforeJoin = layers()
    socket.server({ type: 'joined', sid: 1, sdp: 'a' })
    await joined
    expect(beforeJoin).toEqual([])
    expect(layers()).toEqual([{ type: 'layers', rest: 'off', want: [] }])

    clock.advance(LAYERS_EVERY_MS)
    socket.server({ type: 'peer', sid: 2, user: 'bo' })
    socket.server({ type: 'peer', sid: 3, user: 'cy' })
    expect(layers().at(-1)).toEqual({ type: 'layers', rest: 'off', want: [{ sid: 2, q: 'm' }] })

    link.show({
      cameras: new Map([
        ['bo', 'off'],
        ['cy', 'l'],
        ['di', 'h'],
      ]),
      screens: new Set(['bo']),
    })
    link.show({ cameras: new Map([['cy', 'h']]), screens: new Set(['bo']) })
    expect(layers()).toHaveLength(2)
    clock.advance(LAYERS_EVERY_MS)
    expect(layers().slice(2)).toEqual([
      {
        type: 'layers',
        rest: 'off',
        want: [
          { sid: 2, q: 'h', screen: true },
          { sid: 3, q: 'h' },
        ],
      },
    ])

    clock.advance(LAYERS_EVERY_MS)
    link.show({ cameras: new Map([['cy', 'h']]), screens: new Set(['bo']) })
    socket.server({ type: 'gone', sid: 2 })
    link.show({ cameras: new Map([['cy', 'h']]), screens: new Set(['bo']) })
    expect(layers().at(-1)).toEqual({ type: 'layers', rest: 'off', want: [{ sid: 3, q: 'h' }] })
    expect(layers()).toHaveLength(4)
    link.leave()
    clock.advance(LAYERS_EVERY_MS)
    link.show({ cameras: new Map(), screens: new Set() })
    expect(layers()).toHaveLength(4)
  })
})
