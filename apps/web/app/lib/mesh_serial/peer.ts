// Meshtastic mesh.proto. A transmitter gets a one-shot authorization to
// encode one sealed text frame, never a caller-supplied ToRadio command.
import { BinaryWriter, WireType } from '@bufbuild/protobuf/wire'
import { consumeText } from '../mesh_peer/room'
import { fields, type Observation } from './config'

const BROADCAST = 0xffffffff
const PORT = 300

declare const approval: unique symbol
export interface PeerTransmission {
  readonly [approval]: true
}

export interface PeerRadio {
  send(request: PeerTransmission, signal: AbortSignal): Promise<void>
  listen(receive: (frame: Uint8Array) => void, signal: AbortSignal): Promise<void>
}

export async function approvedPacket(
  request: PeerTransmission,
  fresh: Observation,
  signal: AbortSignal
): Promise<Uint8Array<ArrayBuffer>> {
  const frame = await consumeText(request, fresh, signal)
  signal.throwIfAborted()
  if (frame.length < 43 || frame.length > 219 || frame[0] !== 0x61)
    throw new Error('Invalid mesh text frame.')
  const id = crypto.getRandomValues(new Uint32Array(1))[0] || 1
  // Broadcast on the verified secondary channel, no ack, no MQTT opt-in.
  return new BinaryWriter()
    .tag(1, WireType.LengthDelimited)
    .fork()
    .tag(2, WireType.Bit32)
    .fixed32(BROADCAST)
    .tag(3, WireType.Varint)
    .uint32(fresh.index)
    .tag(4, WireType.LengthDelimited)
    .fork()
    .tag(1, WireType.Varint)
    .uint32(PORT)
    .tag(2, WireType.LengthDelimited)
    .bytes(frame)
    .tag(9, WireType.Varint)
    .uint32(0)
    .join()
    .tag(6, WireType.Bit32)
    .fixed32(id)
    .tag(9, WireType.Varint)
    .uint32(3)
    .join()
    .finish()
}

// Returns only a candidate. Rust must still authenticate its address,
// uplink tag and body before it is displayed, persisted or relayed.
export function incomingPacket(bytes: Uint8Array, observation: Observation): Uint8Array | null {
  if (!bytes.length || bytes.length > 512) return null
  let changed = false
  try {
    const from = fields(bytes, [7, 8], [2, 3, 4, 5, 10])
    // An unsolicited replacement of the local configuration invalidates
    // the review. Never trust a remote NodeInfo as local license evidence.
    changed = from.flag(8) || !!from.part(3) || !!from.part(10)
    const config = from.part(5)
    if (config && fields(config, [], [6]).part(6)) changed = true
    const info = from.part(4)
    if (info) {
      const entry = fields(info, [1], [2])
      const user = entry.part(2)
      if (entry.value(1) === observation.node.number && user && fields(user, [6]).flag(6))
        changed = true
    }
    if (changed) throw new Error('The Meshtastic configuration changed. Reconnect.')
    const packet = from.part(2)
    if (from.count !== 1 || !packet) return null
    const data = fields(packet, [3, 9, 14, 17], [4, 5], [1, 2])
    const source = data.value(1)
    const decoded = data.part(4)
    if (
      !source ||
      source === BROADCAST ||
      source === observation.node.number ||
      data.value(2) !== BROADCAST ||
      data.value(3) !== observation.index ||
      data.flag(14) ||
      data.flag(17) ||
      (data.value(9) ?? 0) > 7 ||
      !decoded ||
      data.part(5)
    )
      return null
    const message = fields(decoded, [1], [2])
    const payload = message.part(2)
    if (
      message.value(1) !== PORT ||
      !payload ||
      payload.length < 43 ||
      payload.length > 219 ||
      payload[0] !== 0x61
    )
      return null
    return payload.slice()
  } catch (error) {
    if (changed) throw error
    return null
  }
}
