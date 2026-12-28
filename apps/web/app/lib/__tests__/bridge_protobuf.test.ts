import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { create, toBinary, type MessageInitShape } from '@bufbuild/protobuf'
import {
  BridgeClientControlSchema,
  BridgeServerControlSchema,
} from '../fed/gen/rchat/p2p/v1/bridge_pb'
import { BridgeLink, type LinkSocket } from '../p2p/bridge/link'
import { CONTROL_PIPE, decodeControl, encodeControl } from '../p2p/bridge/protobuf'
import { fromB64u } from '../p2p/canonical'
import { realClock, type Pipe } from '../p2p/session'

type Control = { op: string; [field: string]: unknown }
type Vector = { msg: Control; wire: string }
const vectors = JSON.parse(
  readFileSync(
    new URL('../../../../../crates/p2p-proto/tests/bridge_controls.json', import.meta.url),
    'utf8'
  )
) as { client: Vector[]; server: Vector[] }

test('every bridge control matches the shared Rust wire vectors', () => {
  expect(vectors.client.map(v => v.msg.op)).toEqual(
    BridgeClientControlSchema.fields.map(f => f.name)
  )
  expect(vectors.server.map(v => v.msg.op)).toEqual(
    BridgeServerControlSchema.fields.map(f => f.name)
  )
  for (const { msg, wire } of vectors.client) {
    expect(encodeControl(msg)).toEqual(fromB64u(wire))
    expect(decodeControl(fromB64u(wire))).toBeNull()
  }
  for (const { msg, wire } of vectors.server) expect(decodeControl(fromB64u(wire))).toEqual(msg)
})

function packet(body: MessageInitShape<typeof BridgeServerControlSchema>['body']) {
  const data = toBinary(BridgeServerControlSchema, create(BridgeServerControlSchema, { body }))
  const bytes = new Uint8Array(4 + data.length)
  new DataView(bytes.buffer).setUint32(0, CONTROL_PIPE)
  bytes.set(data, 4)
  return bytes
}

test('invalid controls are ignored and unknown fields use the text fallback', () => {
  expect(encodeControl({ op: 'later' })).toBeNull()
  expect(encodeControl({ op: 'rooms' })).toBeNull()
  expect(encodeControl({ op: 'close', pipe: 3, later: false })).toBeNull()
  const close = fromB64u(vectors.server.find(v => v.msg.op === 'close')!.wire)
  for (const data of [
    close.slice(4),
    close.slice(0, 4),
    new Uint8Array([...close, ...close.slice(4)]),
    packet({
      case: 'open',
      value: { pipe: 1, src: 'a', answer: 1n << 54n },
    }),
    packet({
      case: 'framed',
      value: {
        room: 'r',
        frames: Array(51).fill({ frame: 'f', id: 'i' }),
      },
    }),
    new Uint8Array((4 << 20) + 1),
  ])
    expect(decodeControl(data)).toBeNull()
})

test('the first config selects the hello format and keeps control bytes opaque inside a pipe', async () => {
  for (const protobuf of [false, true]) {
    const sent: (string | Uint8Array)[] = []
    const socket: LinkSocket = {
      binaryType: '',
      onopen: null,
      onmessage: null,
      onclose: null,
      onerror: null,
      close: () => {},
      send: data => void sent.push(data),
    }
    const hello = { op: 'hello', ik: 'ik', peer: 'bridge' }
    const link = new BridgeLink({
      open: () => socket,
      clock: realClock,
      dialMs: 500,
      retryMs: 10,
      onConfig: config => link.serve(config.on),
      onJoin: async () => ({ ok: false, why: 'refused' }),
      onReplied: () => {},
      onLeave: () => {},
      onUp: () => link.hello(hello.ik, hello.peer),
    })
    const pipes: Pipe[] = []
    await link.transport().listen(
      'bridge',
      pipe => pipes.push(pipe),
      () => {}
    )
    link.start()
    const receive = (data: Uint8Array | string) => socket.onmessage?.({ data })
    receive(
      protobuf
        ? packet({
            case: 'config',
            value: { on: true, serversMax: 50 },
          })
        : JSON.stringify({ op: 'config', on: true, servers_max: 50 })
    )
    expect(sent.shift()).toEqual(protobuf ? encodeControl(hello) : JSON.stringify(hello))
    const pipe = protobuf ? 0 : CONTROL_PIPE
    receive(
      protobuf
        ? packet({
            case: 'open',
            value: { src: 'peer', pipe },
          })
        : JSON.stringify({ op: 'open', src: 'peer', pipe })
    )
    expect(pipes).toHaveLength(1)
    const close = fromB64u(vectors.server.find(v => v.msg.op === 'close')!.wire)
    const events: (string | Uint8Array)[] = []
    pipes[0].onData(data => events.push(data))
    pipes[0].onClose(() => events.push('closed'))
    pipes[0].send(close)
    const data = sent.shift() as Uint8Array
    expect(data.slice(4)).toEqual(close)
    receive(data)
    expect(events).toEqual([close])
    receive(protobuf ? close : JSON.stringify({ op: 'close', pipe }))
    expect(events).toEqual([close, 'closed'])
    link.stop()
  }
})
