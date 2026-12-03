import { describe, expect, test } from 'bun:test'
import { readSfuFrame, SfuClient, sfuLink, type SfuEvents, type SocketLike } from '../sfu/client'
import { drain } from './fixtures'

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
  sender = {
    track: null as FakeTrack | null,
    replaceTrack: async (t: FakeTrack | null) => {
      this.sender.track = t
    },
  }
  directions: string[] = []
  ontrack: ((e: unknown) => void) | null = null
  onconnectionstatechange: (() => void) | null = null
  connectionState = 'new'
  get localDescription() {
    return this.local
  }
  addTransceiver(kind: string, init: { direction: string }) {
    this.directions.push(`${kind}:${init.direction}`)
    return { sender: this.sender }
  }
  async createOffer() {
    return { type: 'offer', sdp: 'client offer' }
  }
  async createAnswer() {
    return { type: 'answer', sdp: `answer ${this.remote.length}` }
  }
  async setLocalDescription(d: RTCSessionDescriptionInit) {
    this.local = d
  }
  async setRemoteDescription(d: RTCSessionDescriptionInit) {
    this.remote.push(d)
  }
  getReceivers() {
    return this.receivers
  }
  close() {
    this.closed = true
  }
  track(sid: string) {
    const track = new FakeTrack()
    this.receivers.push({ track })
    this.ontrack?.({ receiver: {}, track, streams: [{ id: sid }] })
    return track
  }
}

const setup = () => {
  const socket = new FakeSocket()
  const peer = new FakePeer()
  const client = new SfuClient({
    socket: () => socket,
    peer: () => peer as unknown as RTCPeerConnection,
  })
  return { socket, peer, client }
}

const target = { kind: 'voice', channel_id: 7 } as const

describe('SfuClient', () => {
  test('joins with an offer, answers the server, and leave ends every track', async () => {
    const { socket, peer, client } = setup()
    const joined = client.join(target)
    socket.onopen?.()
    await drain()
    expect(peer.directions).toEqual(['audio:sendonly'])
    expect(socket.sent).toEqual([{ type: 'join', target, sdp: 'client offer' }])
    socket.server({ type: 'joined', sid: 4, sdp: 'server answer', extra: true })
    await joined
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
})
