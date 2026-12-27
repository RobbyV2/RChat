// Meshtastic protobufs (mesh.proto, config.proto and channel.proto).
// Read only the fields needed for pairing. No names, positions, messages,
// broker credentials or other nodes' identities go into the returned node.
import { BinaryReader, WireType } from '@bufbuild/protobuf/wire'
import { sha256 } from '../crypto/hash'
import { LICENSED, type MeshConsent, type MeshNode } from '../mesh'
import { Secret } from '../secret'

const PRESETS = [
  'LONG_FAST',
  'LONG_SLOW',
  'VERY_LONG_SLOW',
  'MEDIUM_SLOW',
  'MEDIUM_FAST',
  'SHORT_SLOW',
  'SHORT_FAST',
  'LONG_MODERATE',
  'SHORT_TURBO',
]
const invalid = () => new Error('Invalid Meshtastic configuration.')
const missing = () =>
  new Error('Configure an encrypted RChat secondary channel in Meshtastic first.')

// Reject duplicate or mistyped security-relevant fields. Skip unrelated
// fields, which may be repeated. None of the messages we read use groups.
export function fields(
  bytes: Uint8Array,
  numbers: number[],
  messages: number[] = [],
  fixed: number[] = []
) {
  const reader = new BinaryReader(bytes)
  const values = new Map<number, number>()
  const parts = new Map<number, Uint8Array>()
  while (reader.pos < reader.len) {
    const [tag, type] = reader.tag()
    if (numbers.includes(tag)) {
      if (type !== WireType.Varint || values.has(tag)) throw invalid()
      const n = Number(reader.uint64())
      if (n > 0xffffffff) throw invalid()
      values.set(tag, n)
    } else if (messages.includes(tag)) {
      if (type !== WireType.LengthDelimited || parts.has(tag)) throw invalid()
      parts.set(tag, reader.bytes())
    } else if (fixed.includes(tag)) {
      if (type !== WireType.Bit32 || values.has(tag)) throw invalid()
      values.set(tag, reader.fixed32())
    } else reader.skip(type, tag, 0)
  }
  return {
    count: values.size + parts.size,
    part: (tag: number) => parts.get(tag),
    value: (tag: number) => values.get(tag),
    flag(tag: number) {
      const value = values.get(tag) ?? 0
      if (value > 1) throw invalid()
      return value === 1
    },
  }
}

interface Radio {
  preset: string
  region: number
  mqtt: boolean
  txEnabled: boolean
}

interface Channel {
  index: number
  aead: boolean
  fingerprint: Secret<Uint8Array>
  clearFingerprint(): void
}

export interface Observation extends Radio, Channel {
  node: MeshNode
}

function radio(bytes: Uint8Array): Radio {
  const lora = fields(bytes, [1, 2, 7, 9, 105])
  // LONG_FAST is zero and omitted by proto3 encoders. With use_preset
  // false the modem has custom settings and no preset rate applies.
  const preset = PRESETS[lora.value(2) ?? 0]
  if (!lora.flag(1) || !preset || preset === 'VERY_LONG_SLOW')
    throw new Error('Unsupported modem preset.')
  const region = lora.value(7)
  if (!region) throw new Error('Choose a region in Meshtastic first.')
  return { preset, region, mqtt: lora.flag(105), txEnabled: lora.flag(9) }
}

function secondary(bytes: Uint8Array, slots: Set<number>): Channel | undefined {
  const channel = fields(bytes, [1, 3], [2])
  const index = channel.value(1) ?? 0
  if (index > 7 || slots.has(index)) throw invalid()
  slots.add(index)
  const settings = channel.part(2)
  if (!settings || !channel.value(3)) return
  const config = fields(settings, [5, 6, 8], [2, 3])
  const name = config.part(3)
  if (!name || new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(name) !== 'RChat')
    return
  const key = config.part(2)
  if (
    !index ||
    channel.value(3) !== 2 ||
    !key ||
    (![16, 32].includes(key.length) && !(key.length === 1 && key[0] > 0))
  )
    throw missing()
  // A channel configured as an MQTT gateway can relay other people's
  // traffic. Pairing is not consent to operate a gateway.
  if (config.flag(5) || config.flag(6))
    throw new Error('Turn off MQTT uplink and downlink for the RChat channel in Meshtastic first.')
  // As on the instance, a nonzero one-byte key selects a Meshtastic
  // preset key. Keep only a connection-local fingerprint for read-back.
  const aead = config.flag(8)
  const digest = sha256(key)
  return {
    index,
    aead,
    fingerprint: Secret.of(digest),
    clearFingerprint() {
      digest.fill(0)
    },
  }
}

// Match a complete configuration to a fresh want_config_id. NodeInfo is
// a directory, so only the User on MyNodeInfo.my_node_num proves our mode.
export class ConfigRead {
  private number?: number
  private licensed?: boolean
  private modem?: Radio
  private channel?: Channel
  private readonly slots = new Set<number>()
  private remaining = 4096

  constructor(private readonly request: number) {}

  accept(bytes: Uint8Array): Observation | undefined {
    if (--this.remaining < 0) throw new Error('Too many Meshtastic configuration records.')
    const from = fields(bytes, [7, 8], [2, 3, 4, 5, 10])
    if (from.count > 1) throw invalid()
    if (from.flag(8)) throw new Error('The node restarted. Connect it again.')
    const mine = from.part(3)
    if (mine) {
      if (this.number !== undefined) throw invalid()
      const number = fields(mine, [1]).value(1)
      if (!number || number === 0xffffffff) throw invalid()
      this.number = number
      return
    }
    const complete = from.value(7)
    if (complete !== undefined) {
      if (complete !== this.request || !this.number || !this.modem)
        throw new Error('The node did not return the requested configuration.')
      if (this.licensed !== false) throw new Error("Couldn't verify licensed mode on this node.")
      if (!this.channel) throw missing()
      const channel = this.channel
      this.channel = undefined
      return {
        ...channel,
        ...this.modem,
        node: { number: this.number, isLicensed: false, preset: this.modem.preset, link: 'USB' },
      }
    }
    if (this.number === undefined) return
    const info = from.part(4)
    const config = from.part(5)
    const channel = from.part(10)
    if (info) {
      const entry = fields(info, [1], [2])
      if (entry.value(1) !== this.number) return
      const user = entry.part(2)
      // A present User defaults is_licensed to false in proto3.
      // A missing User must never be interpreted as that default.
      if (!user || this.licensed !== undefined) throw invalid()
      this.licensed = fields(user, [6]).flag(6)
      if (this.licensed) throw new Error(LICENSED)
    } else if (config) {
      const lora = fields(config, [], [6]).part(6)
      if (!lora) return
      if (this.modem) throw invalid()
      this.modem = radio(lora)
    } else if (channel) {
      const match = secondary(channel, this.slots)
      if (!match) return
      if (this.channel) {
        match.clearFingerprint()
        throw new Error('More than one channel is named RChat.')
      }
      this.channel = match
    }
  }

  clear() {
    this.channel?.clearFingerprint()
    this.channel = undefined
  }
}

export function verifyReading(first: Observation, next: Observation) {
  if (
    first.node.number !== next.node.number ||
    first.preset !== next.preset ||
    first.region !== next.region ||
    first.txEnabled !== next.txEnabled ||
    first.index !== next.index ||
    first.mqtt !== next.mqtt ||
    first.aead !== next.aead ||
    !first.fingerprint.same(next.fingerprint)
  )
    throw new Error('The node or its settings changed. Connect it again.')
}

export function verifyConsent(first: Observation, node: number, changes: MeshConsent) {
  if (first.node.number !== node || changes.addRchatChannel !== true)
    throw new Error('Review the selected node again.')
  if (changes.okToMqtt !== first.mqtt)
    throw new Error('The MQTT choice must match the node setting. Change it in Meshtastic first.')
}
