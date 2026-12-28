import { describe, expect, test } from 'bun:test'
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { readFileSync } from 'node:fs'
import { decode } from '../api/gen'
import { readJson } from '../api/masks'
import { ClientFrameSchema } from '../fed/gen/rchat/realtime/v1/client_pb'
import { ServerFrameSchema } from '../fed/gen/rchat/realtime/v1/server_pb'
import { Secret } from '../secret'
import { WsClient } from '../ws'
import { decodeEvent, encodeCommand, WS_PROTOCOL } from '../ws_protobuf'
import { testClock } from './helpers/test_clock'

type Vector = [string, Record<string, unknown> & { type: string }]
const vectors: { commands: Vector[]; events: Vector[] } = JSON.parse(
  readFileSync(
    new URL('../../../../../crates/fed/tests/vectors/realtime.json', import.meta.url),
    'utf8'
  )
)
const bytes = (hex: string) => new Uint8Array(Buffer.from(hex, 'hex'))
const event = (type: string, field?: string) => {
  const found = vectors.events.find(([, item]) => item.type === type && (!field || field in item))
  if (!found) throw new Error(`Missing vector for ${type}`)
  return bytes(found[0]).buffer
}

describe('Rust and browser realtime vectors', () => {
  test('every command uses the generated client oneof and the Rust wire bytes', () => {
    expect(new Set(vectors.commands.map(([, item]) => item.type))).toEqual(
      new Set(ClientFrameSchema.fields.map(f => f.name))
    )
    for (const [hex, input] of vectors.commands) {
      const encoded = encodeCommand(JSON.stringify(input))
      expect(encoded, input.type).toEqual(bytes(hex))
      if (!input.type.startsWith('group_') && input.type !== 'widget_auth')
        expect(decode.ClientMsg.parse(input).ok).toBe(true)
    }
  })

  test('every event restores the authorized fields, optional lists, masks and positions', () => {
    expect(new Set(vectors.events.map(([, item]) => item.type))).toEqual(
      new Set(ServerFrameSchema.fields.map(f => f.name))
    )
    for (const [hex, view] of vectors.events) {
      const raw = decodeEvent(bytes(hex))
      const expected = readJson(JSON.stringify(view))
      expect(raw, view.type).toEqual(expected)
      if (['hello', 'placement_changed', 'trust_low', 'reconnect'].includes(view.type)) continue
      if (view.type.startsWith('widget_') || (view.type === 'ping' && 'at' in view)) continue
      expect(decode.WsEvent.parse(raw).ok, view.type).toBe(true)
    }
  })

  test('unknown cases, malformed input, unsafe integers and text extensions stay distinct', () => {
    expect(encodeCommand('{"type":"typing","scope":"c1","new_field":true}')).toBeNull()
    expect(encodeCommand('{"type":"future"}')).toBeNull()
    expect(decodeEvent(bytes('f27f00'))).toBeUndefined()
    expect(() => decodeEvent(bytes('0a7f'))).toThrow()
    const invalid = create(ServerFrameSchema, {
      event: { case: 'dmClosed', value: { dmId: 1n << 55n, username: 'alice' } },
    })
    expect(() => decodeEvent(toBinary(ServerFrameSchema, invalid))).toThrow()
  })
})

class Socket {
  readyState = 0
  binaryType = 'blob'
  onopen?: () => void
  onclose?: (event: { code: number }) => void
  onmessage?: (event: { data: string | ArrayBuffer }) => void
  sent: (string | Uint8Array)[] = []

  constructor(
    readonly url: string,
    readonly protocol = ''
  ) {}

  open() {
    this.readyState = 1
    this.onopen?.()
  }

  send(frame: string | Uint8Array) {
    this.sent.push(frame)
  }

  command(index: number) {
    const binary = this.sent[index]
    if (typeof binary === 'string') throw new Error('Expected binary command')
    return fromBinary(ClientFrameSchema, binary).command
  }

  close(code = 1000) {
    this.readyState = 3
    this.onclose?.({ code })
  }
}

function setup() {
  const clock = testClock()
  const sockets: Socket[] = []
  const open = (url: string, protocol?: string) => {
    const socket = new Socket(url, protocol)
    sockets.push(socket)
    return socket as unknown as WebSocket
  }
  const client = new WsClient({
    open: protocol => open('wss://chat.example/api/v1/ws', protocol),
    reachable: async () => true,
    groups: () => ({ origin: 'https://chat.example', open }),
  })
  client.start(Secret.of('demo'))
  return { client, clock, sockets, main: sockets[0] }
}

test('the first auth, groups, placement and normal events share the negotiated socket codec', () => {
  const { client, main, sockets } = setup()
  try {
    const seen: string[] = []
    client.onEvent = ev => seen.push(ev.type)
    expect(main.protocol).toBe(WS_PROTOCOL)
    expect(main.binaryType).toBe('arraybuffer')
    main.open()
    expect(main.command(0)).toMatchObject({ case: 'auth', value: { token: 'demo' } })
    expect(main.command(1).case).toBe('viewing')
    client.subscribe(['club'])
    expect(main.command(2)).toMatchObject({ case: 'subscribe', value: { servers: ['club'] } })
    main.onmessage?.({ data: event('hello', 'placement') })
    const group = sockets[1]
    expect(group.protocol).toBe(WS_PROTOCOL)
    group.open()
    expect(group.command(0)).toEqual(main.command(0))
    group.onmessage?.({ data: event('hello', 'group') })
    expect(main.command(3).case).toBe('groupReady')
    group.onmessage?.({ data: event('message') })
    main.onmessage?.({ data: event('message') })
    main.onmessage?.({ data: '{"type":"guest_name","name":"text fallback"}' })
    expect(seen).toEqual(['message', 'guest_name'])
  } finally {
    client.stop()
  }
})

test('a legacy gateway that ignores the subprotocol gets a JSON retry, including auth', () => {
  const { client, main, sockets, clock } = setup()
  try {
    main.close(1006)
    clock.advance(1_500)
    const retry = sockets[1]
    expect(retry.protocol).toBe('')
    retry.open()
    expect(readJson(retry.sent[0] as string)).toMatchObject({ type: 'auth', token: 'demo' })
    client.sendTyping({ type: 'typing', scope: 'c7' })
    expect(retry.sent.at(-1)).toBe('{"type":"typing","scope":"c7"}')
    const seen: string[] = []
    client.onEvent = ev => seen.push(ev.type)
    retry.onmessage?.({ data: event('guest_name') })
    expect(seen).toEqual([])
    retry.onmessage?.({ data: '{"type":"guest_name","name":"legacy"}' })
    expect(seen).toEqual(['guest_name'])
  } finally {
    client.stop()
  }
})
