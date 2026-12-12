import { describe, expect, test } from 'bun:test'
import {
  DISCONNECT_TIMEOUT_MS,
  JOIN_TIMEOUT_MS,
  readSfuFrame,
  readStream,
  SfuClient,
  sfuLink,
  type SocketLike,
} from '../sfu/client'
import { drain } from './fixtures'
import { testClock } from './helpers/test_clock'

const target = { kind: 'voice', channel_id: 2 } as const

function relay() {
  const clock = testClock()
  const socket: SocketLike = {
    send: () => {},
    close: () => {},
    onopen: null,
    onmessage: null,
    onclose: null,
  }
  const peer = {
    connectionState: 'new' as RTCPeerConnectionState,
    onconnectionstatechange: null as (() => void) | null,
    ontrack: null as ((e: unknown) => void) | null,
    addTransceiver: () => ({ sender: { replaceTrack: async () => {} } }),
    getReceivers: () => [],
    createOffer: async () => ({ type: 'offer', sdp: 'offer' }),
    createAnswer: async () => ({ type: 'answer', sdp: 'answer' }),
    localDescription: { sdp: 'local' },
    setLocalDescription: async () => {},
    setRemoteDescription: async () => {},
    close: () => { peer.connectionState = 'closed' },
  }
  const client = new SfuClient({
    socket: () => socket,
    peer: () => peer as unknown as RTCPeerConnection,
  })
  const state = (next: RTCPeerConnectionState) => {
    peer.connectionState = next
    peer.onconnectionstatechange?.()
  }
  const send = (frame: unknown) => socket.onmessage?.({ data: JSON.stringify(frame) })
  const answer = async () => {
    socket.onopen?.()
    await drain()
    send({ type: 'joined', sid: 1, sdp: 'answer' })
    await drain()
  }
  return { client, clock, peer, state, answer, send }
}

describe('media server transport', () => {
  test('the SDP answer alone never moves the call off the mesh', async () => {
    const { client, state, clock, answer, peer } = relay()
    let ready = false
    const joined = client.join(target).then(() => { ready = true })
    await answer()
    expect(ready).toBe(false)
    state('connected')
    await joined
    expect(ready).toBe(true)
    state('disconnected')
    clock.advance(DISCONNECT_TIMEOUT_MS - 1)
    state('connected')
    clock.advance(DISCONNECT_TIMEOUT_MS)
    expect(peer.connectionState).toBe('connected')
    state('disconnected')
    clock.advance(DISCONNECT_TIMEOUT_MS)
    expect(peer.connectionState).toBe('closed')
    expect(clock.pending).toBe(0)
  })

  test('a signaled connection without a working media path times out', async () => {
    const { client, answer, clock, peer } = relay()
    const result = client.join(target).then(() => true, () => false)
    await answer()
    clock.advance(JOIN_TIMEOUT_MS)
    expect(await result).toBe(false)
    expect(peer.connectionState).toBe('closed')
  })

  test('renegotiation cannot stall or queue offers indefinitely', async () => {
    for (const flood of [false, true]) {
      const { client, state, clock, answer, send, peer } = relay()
      const joined = client.join(target)
      state('connected')
      await answer()
      await joined
      peer.setRemoteDescription = () => new Promise<never>(() => {})
      send({ type: 'offer', sdp: 'one' })
      await drain()
      if (flood) {
        for (let i = 0; i < 32; i++) send({ type: 'offer', sdp: 'later' })
      } else clock.advance(JOIN_TIMEOUT_MS)
      expect(peer.connectionState).toBe('closed')
      expect(clock.pending).toBe(0)
    }
  })

  test('only the latest live track of an unnamed source is handed over', async () => {
    const { client, state, answer, peer, send } = relay()
    const tracks: string[] = []
    const link = sfuLink(client, target, {
      track: (user, t) => tracks.push(user + ' ' + t.id),
      ended: () => {},
      gone: () => {},
    })
    const joined = link.join({ kind: 'audio', stop: () => {} } as MediaStreamTrack)
    state('connected')
    await answer()
    await joined
    const track = (id: string, kind = 'audio', readyState = 'live') =>
      peer.ontrack?.({ track: { id, kind, readyState }, streams: [{ id: '2' }] })
    track('old')
    track('camera', 'video', 'ended')
    track('mic')
    send({ type: 'peer', sid: 2, user: 'ana' })
    expect(tracks).toEqual(['ana mic'])
    link.leave()
  })

  test('publisher ids are canonical and frames fit the signaling limit', () => {
    for (const sid of ['0', '01', '-1', '9007199254740992', '1e2', '1-screen-more'])
      expect(readStream('audio', sid)).toBeNull()
    expect(readStream('data', '1')).toBeNull()
    const read = (frame: unknown) => readSfuFrame(JSON.stringify(frame))
    expect(read({ type: 'gone', sid: -1 })).toBeNull()
    expect(read({ type: 'peer', sid: 0, user: null })).toBeNull()
    expect(read({ type: 'peer', sid: 1, user: 'x'.repeat(257) })).toBeNull()
    expect(read({ type: 'offer', sdp: 'x'.repeat(4 * 1024 * 1024) })).toBeNull()
    expect(read({ type: 'offer', sdp: '語'.repeat(1_500_000) })).toBeNull()
  })
})
