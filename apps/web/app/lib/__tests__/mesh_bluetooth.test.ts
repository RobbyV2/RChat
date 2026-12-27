import { BinaryReader } from '@bufbuild/protobuf/wire'
import { expect, test } from 'bun:test'
import { LICENSED } from '../mesh'
import { meshBluetoothMqtt, webBluetoothMesh } from '../mesh_bluetooth'
import { fields } from '../mesh_serial/config'
import type { PeerTransmission } from '../mesh_serial/peer'
import { openText } from '../mesh_peer/rules'
import { epoch, startTestRoom } from './mesh_peer_fixture'
import { waitFor } from './p2p_net'
import { own } from './helpers/fixture'
import { flush, testClock } from './helpers/test_clock'

const service = '6ba1b218-15a8-461f-9fa8-5dcae273eafd'
const to = 'f75c76d2-129e-4dad-a1dd-7866124401e7'
const from = '2c55e69e-4993-11ed-b878-0242ac120002'
const count = 'ed9da18c-a800-4f66-a670-aa7547e34453'
const consent = { addRchatChannel: true, okToMqtt: false } as const

function replace(name: string, value: unknown) {
  own(Object.getOwnPropertyDescriptor(globalThis, name), old => {
    if (old) Object.defineProperty(globalThis, name, old)
    else Reflect.deleteProperty(globalThis, name)
  })
  Object.defineProperty(globalThis, name, { configurable: true, value })
}

class Events extends EventTarget {
  listeners = 0
  override addEventListener(...args: Parameters<EventTarget['addEventListener']>) {
    super.addEventListener(...args)
    this.listeners++
  }
  override removeEventListener(...args: Parameters<EventTarget['removeEventListener']>) {
    super.removeEventListener(...args)
    this.listeners--
  }
}

// In-memory chooser and GATT server. Even the response id comes from
// inspecting the actual command rather than stubbing the protocol reader.
class Node {
  readonly clock = testClock()
  readonly lifetime = own(new AbortController(), controller => controller.abort())
  readonly signal = this.lifetime.signal
  readonly userActivation = { isActive: true }
  readonly device = new Events()
  readonly service = {
    uuid: service,
    device: this.device,
    getCharacteristic: (id: string) => this.get(id),
  }
  readonly to = {
    uuid: to,
    service: this.service,
    properties: { write: true },
    writeValueWithResponse: (data: Uint8Array) => this.write(data),
  }
  readonly from = {
    uuid: from,
    service: this.service,
    properties: { read: true },
    readValue: () => this.read(),
  }
  readonly count = Object.assign(new Events(), {
    uuid: count,
    service: this.service,
    properties: { notify: true },
    startNotifications: async () => {
      this.active = true
    },
    stopNotifications: async () => {
      this.active = false
    },
  })
  readonly picks: unknown[] = []
  readonly writes: Uint8Array[] = []
  readonly values: Uint8Array[] = []
  readonly queue: number[][] = []
  connected = false
  active = false
  key = 1
  owner = 42
  license = 0
  transmit = 1
  answer = true
  connects = 0

  constructor() {
    Object.assign(this.device, { gatt: this })
    replace('isSecureContext', true)
    replace('navigator', { bluetooth: this, userActivation: this.userActivation })
  }

  async requestDevice(options: unknown) {
    this.picks.push(options)
    return this.device
  }
  async connect() {
    this.connects++
    this.connected = true
    return this
  }
  disconnect() {
    this.connected = false
    this.device.dispatchEvent(new Event('gattserverdisconnected'))
  }
  async getPrimaryService(id: string) {
    expect(id).toBe(service)
    return this.service
  }
  async get(id: string): Promise<unknown> {
    return { [to]: this.to, [from]: this.from, [count]: this.count }[id]
  }
  notify() {
    this.count.dispatchEvent(new Event('characteristicvaluechanged'))
  }
  async read() {
    const bytes = Uint8Array.of(77, ...(this.queue.shift() ?? []), 88)
    this.values.push(bytes)
    return new DataView(bytes.buffer, 1, bytes.length - 2)
  }
  async write(data: Uint8Array) {
    expect(this.active).toBe(true)
    this.writes.push(data.slice())
    const proto = new BinaryReader(data)
    expect(proto.tag()).toEqual([3, 0])
    expect(proto.uint32() & 1).toBe(1)
    expect(proto.pos).toBe(proto.len)
    if (this.answer)
      this.queue.push(
        [0x1a, 2, 8, 42],
        [0x22, 6, 8, this.owner, 0x12, 2, 0x30, this.license],
        [0x2a, 8, 0x32, 6, 8, 1, 0x38, 1, 0x48, this.transmit],
        [0x52, 16, 8, 1, 0x12, 10, 0x12, 1, this.key, 0x1a, 5, 82, 67, 104, 97, 116, 0x18, 2],
        [0x38, ...data.slice(1)]
      )
  }
  choose() {
    return webBluetoothMesh()!(this.signal)
  }
  checkClosed() {
    expect(this.connected).toBe(false)
    expect(this.active).toBe(false)
    expect(this.device.listeners).toBe(0)
    expect(this.count.listeners).toBe(0)
    expect(this.clock.pending).toBe(0)
  }
}

test('secure support detection is passive and each picker needs fresh user activation', async () => {
  const node = new Node()
  node.userActivation.isActive = false
  const choose = webBluetoothMesh()!
  await expect(choose(node.signal)).rejects.toThrow('connect button')
  node.userActivation.isActive = true
  await expect(choose(AbortSignal.abort())).rejects.toThrow()
  expect(node.picks).toHaveLength(0)
  const selected = choose(node.signal)
  expect(node.picks).toEqual([{ filters: [{ services: [service] }] }])
  const link = await selected
  link.close()
  node.userActivation.isActive = false
  await expect(choose(node.signal)).rejects.toThrow('connect button')
  expect(node.picks).toHaveLength(1)
  expect(node.writes).toHaveLength(0)
  node.checkClosed()
  replace('isSecureContext', false)
  expect(webBluetoothMesh()).toBeNull()
})

test('wrong service, characteristic identity or properties prevent any command', async () => {
  for (const mismatch of ['service', 'from', 'to', 'count']) {
    const node = new Node()
    if (mismatch === 'service') node.service.uuid = 'other'
    if (mismatch === 'from') node.from.uuid = 'other'
    if (mismatch === 'to') node.to.properties.write = false
    if (mismatch === 'count') node.count.properties.notify = false
    await expect(node.choose()).rejects.toThrow()
    expect(node.writes).toHaveLength(0)
    node.checkClosed()
  }
})

test('pairing checks consent and re-reads the selected node, never writes configuration', async () => {
  const node = new Node()
  const link = await node.choose()
  expect(meshBluetoothMqtt(link)).toBeUndefined()
  await expect(link.setup(42, consent, node.signal)).rejects.toThrow('Read')
  const first = await link.read(node.signal)
  expect(first).toEqual({ link: 'Bluetooth', number: 42, isLicensed: false, preset: 'LONG_FAST' })
  expect(meshBluetoothMqtt(link)).toBe(false)
  await expect(link.setup(55, consent, node.signal)).rejects.toThrow('selected node')
  await expect(link.setup(42, { ...consent, okToMqtt: true }, node.signal)).rejects.toThrow('MQTT')
  expect(node.writes).toHaveLength(1)
  expect(await link.setup(42, consent, node.signal)).toEqual(first)
  expect(node.count.listeners).toBe(0)
  node.key = 2
  await expect(link.setup(42, consent, node.signal)).rejects.toThrow('changed')
  expect(node.writes).toHaveLength(3)
  expect(meshBluetoothMqtt(link)).toBeUndefined()
  for (const value of node.values)
    expect([...value]).toEqual([77, ...Array<number>(value.length - 2).fill(0), 88])
  node.checkClosed()
})

test('requires the local unlicensed user, matching completion and a bounded encrypted channel', async () => {
  for (const [change, reason] of [
    [{ owner: 43 }, 'licensed mode'],
    [{ license: 1 }, LICENSED],
    [{ key: 0 }, 'secondary channel'],
    [{ queue: [[0x38, 0]] }, 'requested configuration'],
    [{ queue: [Array<number>(513).fill(1)] }, 'too large'],
  ] as const) {
    const node = new Node()
    Object.assign(node, change)
    const link = await node.choose()
    await expect(link.read(node.signal)).rejects.toThrow(reason)
    node.checkClosed()
  }
})

test('coalesces notifications racing an empty read and excludes overlapping queries', async () => {
  const node = new Node()
  const link = await node.choose()
  node.queue.push([])
  const read = node.read.bind(node)
  node.read = async () => {
    const view = await read()
    if (!view.byteLength) {
      node.notify()
      node.notify()
    }
    return view
  }
  const pending = link.read(node.signal)
  await expect(link.read(node.signal)).rejects.toThrow('Already')
  expect((await pending).number).toBe(42)
  expect(node.values).toHaveLength(6)
  expect(node.count.listeners).toBe(0)
  node.disconnect()
  expect(meshBluetoothMqtt(link)).toBeUndefined()
  node.checkClosed()
})

test('abandoned chooser and late connection cannot start discovery', async () => {
  const node = new Node()
  const picker = Promise.withResolvers<Events>()
  node.requestDevice = () => picker.promise
  const selection = node.choose()
  node.lifetime.abort()
  await expect(selection).rejects.toThrow()
  picker.resolve(node.device)
  await flush()
  expect(node.connects).toBe(0)
  node.checkClosed()

  const delayed = new Node()
  const started = Promise.withResolvers<void>()
  const connect = delayed.connect.bind(delayed)
  delayed.connect = () => started.promise.then(connect)
  const pending = delayed.choose()
  await flush()
  delayed.clock.advance(30_000)
  await expect(pending).rejects.toThrow('in time')
  started.resolve()
  await flush()
  delayed.checkClosed()
})

test('abort, disconnect and timeout end a silent query and remove all observers', async () => {
  for (const stop of ['lifetime', 'read', 'disconnect', 'timeout']) {
    const node = new Node()
    node.answer = false
    const link = await node.choose()
    const request = new AbortController()
    const pending = link.read(request.signal)
    await flush()
    expect(node.values).toHaveLength(1)
    if (stop === 'lifetime') node.lifetime.abort()
    if (stop === 'read') request.abort()
    if (stop === 'disconnect') node.disconnect()
    if (stop === 'timeout') node.clock.advance(30_000)
    await expect(pending).rejects.toThrow()
    node.notify()
    link.close()
    node.checkClosed()
    expect(node.values).toHaveLength(1)
  }
})

test('a late notification subscription is stopped without a configuration write', async () => {
  const node = new Node()
  const link = await node.choose()
  const start = Promise.withResolvers<void>()
  const subscribe = node.count.startNotifications
  node.count.startNotifications = () => start.promise.then(subscribe)
  const pending = link.read(node.signal)
  await flush()
  expect(node.count.listeners).toBe(1)
  link.close()
  await expect(pending).rejects.toThrow()
  start.resolve()
  await flush()
  expect(node.writes).toHaveLength(0)
  node.checkClosed()
})

const sealed = Uint8Array.of(0x61, ...new Uint8Array(42))

test('listening requires review, filters other channels and stops before the next query', async () => {
  const node = new Node()
  const link = await node.choose()
  const peer = link.peer!
  const stop = new AbortController()
  const frames: Uint8Array[] = []
  const receive = (bytes: Uint8Array) => frames.push(bytes)
  await link.read(node.signal)
  await expect(peer.listen(receive, stop.signal)).rejects.toThrow('Review')
  await link.setup(42, consent, node.signal)
  const listening = peer.listen(receive, stop.signal)
  await flush()
  const broadcast = [13, 43, 0, 0, 0, 21, 255, 255, 255, 255]
  const data = [34, 48, 8, 0xac, 2, 18, 43, ...sealed]
  const packet = (index: number) => [0x12, 62, ...broadcast, 24, index, ...data]
  node.queue.push(packet(2), packet(1))
  node.notify()
  await flush()
  expect(frames).toEqual([sealed])
  stop.abort()
  await listening
  expect(node.count.listeners).toBe(0)
  expect(node.active).toBe(false)
  expect(node.connected).toBe(true)
  await expect(peer.send({} as PeerTransmission, node.signal)).rejects.toThrow('No pending')
  expect(node.writes).toHaveLength(3)
  node.checkClosed()
})

test('only a fresh, separately authorized peer text may write a raw port-300 packet', async () => {
  for (const mode of ['approved', 'cancelled', 'changed', 'disabled', 'licensed', 'expired']) {
    const node = new Node()
    if (mode === 'disabled') node.transmit = 0
    const link = await node.choose()
    // Use the actual room exchange and WASM sender. Only the browser
    // transport and lock scheduler are in-memory test doubles.
    const approval = new AbortController()
    Object.assign(navigator, {
      locks: {
        request: async (_: string, _opts: unknown, run: () => Promise<unknown>) => {
          const result = await run()
          if (mode === 'cancelled') approval.abort()
          if (mode === 'expired') mark.abort()
          return result
        },
      },
    })
    const reading = await link.read(node.signal)
    const { room, keys, lines, mark } = await startTestRoom(link, reading, approval.signal)
    if (mode === 'changed') node.key = 2
    if (mode === 'licensed') node.license = 1
    const packets: Uint8Array[] = []
    const write = node.write.bind(node)
    node.write = async bytes => {
      if (bytes[0] === 0x18) return write(bytes)
      packets.push(bytes.slice())
    }
    const pending = room.send('test text')
    if (mode === 'approved') {
      await pending
      expect(packets).toHaveLength(1)
      const packet = fields(fields(packets[0], [], [1]).part(1)!, [3], [4], [2])
      expect(packet.value(2)).toBe(0xffffffff)
      expect(packet.value(3)).toBe(1)
      const data = fields(packet.part(4)!, [1], [2])
      expect(data.value(1)).toBe(300)
      expect(openText(keys[0].peer, data.part(2)!, epoch)?.text).toBe('test text')
      await expect(room.send('too soon')).rejects.toThrow('Next mesh message')
      const remote = keys[0].own.seal_reserved('reply', 5, 0, epoch, 120, true, false)!
      const payload = [8, 0xac, 2, 18, remote.length, ...remote]
      const envelope = [
        13,
        43,
        0,
        0,
        0,
        21,
        255,
        255,
        255,
        255,
        24,
        1,
        34,
        payload.length,
        ...payload,
      ]
      const received = [0x12, envelope.length, ...envelope]
      const forged = received.slice()
      forged[forged.length - 1] ^= 1
      node.queue.push(forged, received, received)
      node.notify()
      await waitFor(() => lines.length === 2 && !node.queue.length, 'peer reply', 1000)
      expect(lines.map(line => [line.mine, line.text])).toEqual([
        [true, 'test text'],
        [false, 'reply'],
      ])
      expect(packets).toHaveLength(1)
    } else {
      await expect(pending).rejects.toThrow()
      expect(packets).toHaveLength(0)
    }
    room.close()
    await flush()
    expect(node.writes).toHaveLength(3)
    node.checkClosed()
  }
})
