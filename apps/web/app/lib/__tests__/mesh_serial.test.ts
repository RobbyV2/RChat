import { BinaryWriter, WireType } from '@bufbuild/protobuf/wire'
import { describe, expect, test } from 'bun:test'
import { createApi } from '../api'
import { sendTo } from '../asks'
import { LICENSED } from '../mesh'
import { ConfigRead, verifyConsent, verifyReading } from '../mesh_serial/config'
import {
  changeDownlink,
  channelLimit,
  downlinkDevice,
  readDownlinks,
} from '../mesh_serial/downlink'
import { configRequest, SerialFrames } from '../mesh_serial/frames'

// Local wire fixtures only. No browser permissions, radio or network.
describe('Meshtastic serial framing', () => {
  test('the command requests config only, with a big-endian length and a protobuf id', () => {
    expect([...configRequest(300)]).toEqual([0x94, 0xc3, 0, 3, 0x18, 0xac, 2])
    for (const id of [0, -1, 1.5, 2 ** 32]) expect(() => configRequest(id)).toThrow()
  })

  test('handles boot logs, partial headers and adjacent frames', () => {
    const frames = new SerialFrames()
    const results: number[][] = []
    const feed = (...bytes: number[]) => {
      for (const value of bytes) {
        const frame = frames.byte(value)
        if (frame) results.push([...frame])
      }
    }
    feed(65, 10, 0x94)
    feed(0x94, 0xc3, 0)
    feed(3, 0x38, 0xac)
    expect(results).toEqual([])
    feed(2, 0x94, 0xc3, 2, 0, ...Array<number>(512).fill(0x94))
    expect(results).toEqual([[0x38, 0xac, 2], Array<number>(512).fill(0x94)])
    feed(0x94, 0xc3, 0, 2, 0x08)
    frames.clear()
    feed(42)
    expect(results).toHaveLength(2)
  })

  test('rejects invalid lengths and limits console noise before parsing a record', () => {
    const feed = (bytes: number[]) => {
      const frames = new SerialFrames()
      for (const byte of bytes) frames.byte(byte)
    }
    expect(() => feed([0x94, 0xc3, 0, 0])).toThrow('size')
    expect(() => feed([0x94, 0xc3, 2, 1])).toThrow('size')
    expect(() => feed(Array<number>(5000).fill(0))).toThrow('framing')
  })
})

const bytes = (...values: number[]) => Uint8Array.of(...values)
const own = bytes(0x1a, 2, 8, 42)
const complete = bytes(0x38, 0xac, 2)
const user = (node: number, licensed: number) => bytes(0x22, 6, 8, node, 0x12, 2, 0x30, licensed)
const modem = (mqtt: number, preset = 0) =>
  bytes(0x2a, 13, 0x32, 11, 8, 1, 0x10, preset, 0x38, 1, 0x48, 1, 0xc8, 6, mqtt)

function channel({
  role = 2,
  index = 1,
  length = 16,
  fill = 9,
  uplink = false,
  downlink = false,
} = {}) {
  const settings = new BinaryWriter()
    .tag(2, WireType.LengthDelimited)
    .bytes(new Uint8Array(length).fill(fill))
    .tag(3, WireType.LengthDelimited)
    .string('RChat')
    .tag(5, WireType.Varint)
    .bool(uplink)
    .tag(6, WireType.Varint)
    .bool(downlink)
    .finish()
  const wrapped = new BinaryWriter()
    .tag(1, WireType.Varint)
    .uint32(index)
    .tag(2, WireType.LengthDelimited)
    .bytes(settings)
    .tag(3, WireType.Varint)
    .uint32(role)
    .finish()
  return new BinaryWriter().tag(10, WireType.LengthDelimited).bytes(wrapped).finish()
}

function snapshot(...parts: Uint8Array[]) {
  const read = new ConfigRead(300)
  try {
    read.accept(own)
    for (const part of parts) read.accept(part)
    const result = read.accept(complete)
    if (!result) throw new Error('No completed config')
    return result
  } finally {
    read.clear()
  }
}

describe('serial configuration and consent', () => {
  test('requires a matching completion, local User, preset and secondary channel', () => {
    const read = new ConfigRead(300)
    read.accept(own)
    expect(() => read.accept(bytes(0x38, 1))).toThrow('requested configuration')
    expect(() => snapshot(user(99, 0), modem(0), channel())).toThrow('licensed mode')
    expect(() => snapshot(user(42, 0), modem(0))).toThrow('secondary channel')
    expect(() => snapshot(user(42, 0), modem(0, 2))).toThrow('Unsupported')
    expect(() => snapshot(user(42, 0), bytes(0x2a, 2, 0x32, 0))).toThrow('Unsupported')
    expect(() => snapshot(user(42, 0), bytes(0x2a, 4, 0x32, 2, 8, 1))).toThrow('region')
    expect(() => snapshot(user(42, 0), bytes(0x40, 1))).toThrow('restarted')
  })

  test('a nearby user never proves the local license and malformed booleans fail closed', () => {
    expect(() => snapshot(user(23, 0), user(42, 1))).toThrow(LICENSED)
    expect(() => snapshot(user(42, 2))).toThrow('Invalid')
    expect(() => snapshot(user(42, 0), modem(2))).toThrow('Invalid')
    expect(() => snapshot(user(42, 0), user(42, 0))).toThrow('Invalid')
    expect(() => snapshot(bytes(0x22, 2, 8, 42))).toThrow('Invalid')
    expect(() => snapshot(bytes(0x22, 6, 8, 42, 0x12, 2, 0x32, 0))).toThrow('Invalid')
  })

  test('defaults omitted proto3 fields only within a present User or LoRa record', () => {
    const unlicensed = bytes(0x22, 4, 8, 42, 0x12, 0)
    const defaults = bytes(0x2a, 6, 0x32, 4, 8, 1, 0x38, 1)
    const result = snapshot(user(23, 1), channel(), defaults, unlicensed)
    expect(result.node).toEqual({ number: 42, link: 'USB', preset: 'LONG_FAST', isLicensed: false })
    expect(result.mqtt).toBe(false)
  })

  test('reads the independent Meshtastic stream records used by the instance', () => {
    const literal = bytes(
      0x52,
      16,
      8,
      1,
      0x12,
      10,
      0x12,
      1,
      1,
      0x1a,
      5,
      82,
      67,
      104,
      97,
      116,
      0x18,
      2
    )
    const result = snapshot(literal, modem(1, 3), user(42, 0))
    expect(result.node.preset).toBe('MEDIUM_SLOW')
    expect(result.txEnabled).toBe(true)
    expect(result.mqtt).toBe(true)
  })

  test('rejects primary, clear, ambiguous and gateway channels without writing changes', () => {
    for (const options of [{ role: 1 }, { index: 0 }, { length: 0 }, { length: 1, fill: 0 }])
      expect(() => snapshot(channel(options))).toThrow('secondary channel')
    expect(() => snapshot(channel(), channel())).toThrow('Invalid')
    expect(() => snapshot(channel({ index: 8 }))).toThrow('Invalid')
    expect(() => snapshot(channel(), channel({ index: 2 }))).toThrow('More than one')
    expect(() => snapshot(channel({ uplink: true }))).toThrow('MQTT')
    expect(() => snapshot(channel({ downlink: true }))).toThrow('MQTT')
  })

  test('compares the actual configuration on read-back and never widens MQTT consent', () => {
    const seen = (mqtt = 0, preset = 0, fill = 9) =>
      snapshot(user(42, 0), modem(mqtt, preset), channel({ fill }))
    const first = seen()
    const on = seen(1)
    const consent = { addRchatChannel: true, okToMqtt: false } as const
    verifyReading(first, seen())
    verifyConsent(first, 42, consent)
    verifyConsent(on, 42, { ...consent, okToMqtt: true })
    expect(() => verifyConsent(first, 44, consent)).toThrow('selected node')
    expect(() => verifyConsent(on, 42, consent)).toThrow('MQTT')
    expect(() => verifyConsent(first, 42, { ...consent, okToMqtt: true })).toThrow('MQTT')
    for (const changed of [on, seen(0, 1), seen(0, 0, 12)])
      expect(() => verifyReading(first, changed)).toThrow('changed')
  })
})

test('downlink requires the session device, preserves the channel cap and updates only one choice', async () => {
  const device = { id: 8, device_id: 'local', node_num: 42, scopes: ['c1', 'c2', 'c3', 'c4', 'd5'] }
  const other = { ...device, id: 9, device_id: 'other' }
  const value = { device: 8, scopes: ['c1', 'c2', 'c3'] }
  const { signal } = new AbortController()
  expect(downlinkDevice([other, device], value)).toBe(device)
  expect(downlinkDevice([other], value)).toBeNull()
  expect(downlinkDevice([device], { device: null, scopes: [] })).toBeNull()
  expect(channelLimit(value, 'c4')).toBe(true)
  expect(channelLimit(value, 'd5')).toBe(false)
  expect(channelLimit(value, 'c1')).toBe(false)
  expect(() => changeDownlink(other, value, 'c1', false, signal)).toThrow('Refresh')
  expect(() => changeDownlink(device, value, 'c4', true, signal)).toThrow('three')
  expect(() => changeDownlink(device, value, 'd6', true, signal)).toThrow('Refresh')
  const api = createApi('/api')
  const calls: unknown[] = []
  api.send = async (method, path, body, options) => {
    expect(options?.signal).toBe(signal)
    calls.push([method, path, body])
    return Response.json(method === 'GET' ? value : { device: 8, scopes: ['c2', 'c3'] })
  }
  const read = await sendTo({ api }, readDownlinks(signal))
  await sendTo({ api }, changeDownlink(device, read, 'c1', false, signal))
  expect(calls).toEqual([
    ['GET', '/mesh/settings', undefined],
    ['PUT', '/mesh/settings', { device: 8, scope: 'c1', enabled: false }],
  ])
})
