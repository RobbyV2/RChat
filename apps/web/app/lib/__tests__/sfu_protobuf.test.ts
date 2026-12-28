import { describe, expect, test } from 'bun:test'
import { create, fromBinary, toBinary, type MessageInitShape } from '@bufbuild/protobuf'
import { readFileSync } from 'node:fs'
import { toBase64Url } from '../bytes'
import {
  ClientFrameSchema,
  OpenSchema,
  RelayCommandSchema,
  RelayEventSchema,
  ServerFrameSchema,
  Source,
  WorkerPacketSchema,
} from '../fed/gen/rchat/sfu/v1/sfu_pb'
import { endpointsFrom, InstanceConnection } from '../instances'
import { Secret } from '../secret'
import { readSfuFrame, SfuClient, type SocketLike } from '../sfu/client'
import { SFU_PROTOCOL, sendSfuFrame, type SfuCommand } from '../sfu/protobuf'
import { TRACKS_MAX } from '../sfu/subscriptions'
import { drain } from './fixtures'
import { testClock } from './helpers/test_clock'

type Vector<T> = { frame: T; hex: string }
const vectors = JSON.parse(
  readFileSync(
    new URL('../../../../server/src/sfu/signal/protobuf/frames.json', import.meta.url),
    'utf8'
  )
) as { client: Vector<SfuCommand>[]; server: Vector<{ type: string }>[] }

const bytes = (hex: string) => new Uint8Array(Buffer.from(hex, 'hex'))
const encode = (frame: SfuCommand) => {
  const out: Uint8Array[] = []
  sendSfuFrame(
    {
      protocol: SFU_PROTOCOL,
      send: data => {
        if (typeof data === 'string') throw new Error('Expected a binary command')
        out.push(data)
      },
    },
    frame
  )
  expect(out).toHaveLength(1)
  return out[0]
}

const binary = (kind: MessageInitShape<typeof ServerFrameSchema>['kind']) =>
  toBinary(ServerFrameSchema, create(ServerFrameSchema, { kind })).buffer

describe('SFU Protobuf', () => {
  test('the sealed worker and signed federation envelopes expose only their allowed operations', () => {
    expect(OpenSchema.fields.map(field => field.name)).toEqual([
      'handle',
      'uid',
      'target',
      'offer',
      'subscriptions',
    ])
    expect(WorkerPacketSchema.oneofs[0].fields.map(field => field.name)).toEqual([
      'open',
      'answer',
      'offer',
      'layers',
      'refresh',
      'leave',
      'joined',
      'rejected',
      'server_offer',
      'server_answer',
      'peer',
      'gone',
      'subscriptions',
      'error',
      'refreshed',
      'left',
    ])
    expect(RelayCommandSchema.oneofs[0].fields.map(field => field.name)).toEqual([
      'join',
      'answer',
      'offer',
      'layers',
      'keep',
      'leave',
    ])
    expect(RelayEventSchema.oneofs[0].fields.map(field => field.name)).toEqual([
      'ready',
      'delivery',
    ])
  })

  test('shared Rust vectors cover every client command and server event', () => {
    expect(vectors.client.map(v => v.frame.type)).toEqual(ClientFrameSchema.fields.map(f => f.name))
    expect(vectors.server.map(v => v.frame.type)).toEqual(ServerFrameSchema.fields.map(f => f.name))
    let protobuf = 0
    let json = 0
    for (const { frame, hex } of vectors.client) {
      const wire = encode(frame)
      expect(Buffer.from(wire).toString('hex')).toBe(hex)
      expect(fromBinary(ClientFrameSchema, wire).kind.case).toBe(frame.type)
      protobuf += wire.length
      json += Buffer.byteLength(JSON.stringify(frame))
    }
    for (const { frame, hex } of vectors.server) {
      const wire = bytes(hex)
      const actual = readSfuFrame(wire.buffer, SFU_PROTOCOL)
      expect(actual?.type).toBe(frame.type)
      expect(actual).toEqual(readSfuFrame(JSON.stringify(frame)))
      protobuf += wire.length
      json += Buffer.byteLength(JSON.stringify(frame))
    }
    expect([vectors.client.length, vectors.server.length]).toEqual([6, 8])
    expect([protobuf, json]).toEqual([327, 1031])
  })

  test('sfuSocket negotiates before sending the credential, then uses only the selected encoding', () => {
    const connection = new InstanceConnection(endpointsFrom('https://media.example', null))
    for (const protocol of [SFU_PROTOCOL, '']) {
      const outgoing: (string | Uint8Array)[] = []
      const open: (() => void)[] = []
      const socket = {
        protocol,
        binaryType: 'blob',
        addEventListener: (event: string, callback: () => void) => {
          if (event === 'open') open.push(callback)
        },
        send: (data: string | Uint8Array) => outgoing.push(data),
      }
      connection.api.socket = (url, requested) => {
        expect(url).toMatch(/^wss:\/\/media\.example\/api\/(?:v1\/)?sfu\/ws$/)
        expect(requested).toBe(protocol || undefined)
        return socket as unknown as WebSocket
      }
      connection.ws.credential = () => Secret.of('test-only')
      connection.sfuSocket(!protocol)
      expect(socket.binaryType).toBe('arraybuffer')
      expect(outgoing).toEqual([])
      open[0]()
      expect(outgoing).toHaveLength(1)
      const auth = vectors.client[0]
      if (protocol) expect(outgoing[0]).toEqual(bytes(auth.hex))
      else expect(outgoing[0]).toEqual(JSON.stringify(auth.frame))
    }
  })

  test('a browser that rejected the upgrade retries only once, before auth', async () => {
    for (const opened of [false, true]) {
      const clock = testClock()
      const attempts: boolean[] = []
      const sockets: SocketLike[] = []
      const client = new SfuClient({
        socket: legacy => {
          attempts.push(!!legacy)
          const ws: SocketLike = {
            protocol: '',
            send() {},
            close() {},
            onopen: null,
            onmessage: null,
            onclose: null,
          }
          sockets.push(ws)
          return ws
        },
        peer: () =>
          ({
            addTransceiver: () => ({ sender: {}, receiver: { track: {} } }),
            getReceivers: () => [],
            close() {},
          }) as unknown as RTCPeerConnection,
      })
      const joined = client.join({ kind: 'voice', channel_id: 7 }).catch(() => false)
      if (opened) sockets[0].onopen?.()
      sockets[0].onclose?.()
      sockets[1]?.onclose?.()
      expect(attempts).toEqual(opened ? [false] : [false, true])
      expect(await joined).toBe(false)
      expect(clock.pending).toBe(0)
    }
  })

  test('a live client keeps auth separate from call controls and rejects text after negotiation', async () => {
    const clock = testClock()
    const sent: string[] = []
    const socket: SocketLike = {
      protocol: SFU_PROTOCOL,
      onopen: null,
      onmessage: null,
      onclose: null,
      send(data) {
        if (typeof data === 'string') throw new Error('Unexpected text')
        sent.push(fromBinary(ClientFrameSchema, data).kind.case!)
      },
      close() {},
    }
    const peer = {
      addTransceiver: () => ({ sender: {}, receiver: { track: {} } }),
      createOffer: async () => ({ type: 'offer', sdp: 'v=0' }),
      setLocalDescription: async () => {},
      setRemoteDescription: async () => {},
      createAnswer: async () => ({ type: 'answer', sdp: 'v=0' }),
      getReceivers: () => [],
      localDescription: { sdp: 'v=0' },
      connectionState: 'connected',
      close() {},
    }
    const client = new SfuClient({
      socket: () => socket,
      peer: () => peer as unknown as RTCPeerConnection,
    })
    const joining = client.join({ kind: 'dm', dm_id: 5 })
    socket.onopen?.()
    await drain()
    socket.onmessage?.({ data: '{"type":"joined","sid":9,"sdp":"v=0"}' })
    expect(client.sid).toBeNull()
    socket.onmessage?.({ data: binary({ case: 'joined', value: { sid: 7n, sdp: 'v=0' } }) })
    await joining
    expect(client.sid).toBe('7')
    socket.onmessage?.({ data: binary({ case: 'offer', value: { sdp: 'v=0' } }) })
    await drain()
    client.layers({ rest: 'off', want: [] })
    client.leave()
    expect(sent).toEqual(['join', 'answer', 'layers', 'leave'])
    expect(clock.pending).toBe(0)
  })

  test('P2P room IDs use 32 bytes and never select a voice channel or DM', () => {
    const raw = new Uint8Array(32).fill(255)
    const join = (rid: string) =>
      encode({
        type: 'join',
        target: { kind: 'p2p', rid },
        sdp: 'v=0',
        subscriptions: true,
      })
    const frame = fromBinary(ClientFrameSchema, join(toBase64Url(raw))).kind
    if (frame.case !== 'join') throw new Error('Expected a join')
    expect(frame.value.target?.kind).toEqual({ case: 'rid', value: raw })
    expect(() => join('short')).toThrow()
    expect(() => join(toBase64Url(raw) + '=')).toThrow()
  })

  test('binary frames have the same safe integer, track, string and byte limits as text', () => {
    const track = { sid: 9n, track: '0', source: Source.AUDIO }
    for (const data of [
      new Uint8Array([0xff]).buffer,
      new Uint8Array([0x7a, 0]).buffer,
      new ArrayBuffer(4 * 1024 * 1024 + 1),
      binary({ case: 'gone', value: { sid: 0n } }),
      binary({ case: 'gone', value: { sid: 1n << 53n } }),
      binary({ case: 'peer', value: { sid: 7n, user: 'x'.repeat(257) } }),
      binary({ case: 'offer', value: { sdp: '' } }),
      binary({ case: 'subscriptions', value: { tracks: [track, track] } }),
      binary({
        case: 'subscriptions',
        value: { tracks: [{ ...track, source: Source.UNSPECIFIED }] },
      }),
      binary({
        case: 'subscriptions',
        value: {
          tracks: Array.from({ length: TRACKS_MAX + 1 }, (_, i) => ({
            ...track,
            track: String(i),
          })),
        },
      }),
    ])
      expect(readSfuFrame(data, SFU_PROTOCOL)).toBeNull()
    expect(readSfuFrame(binary({ case: 'left', value: {} }))).toBeNull()
    expect(readSfuFrame(new Uint8Array([0x42, 0, 0xf8, 1, 1]).buffer, SFU_PROTOCOL)).toEqual({
      type: 'left',
    })
  })
})
