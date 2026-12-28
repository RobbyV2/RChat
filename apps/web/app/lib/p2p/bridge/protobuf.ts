// The private bridge link keeps the member pipes' four-byte big-endian
// header. Only a negotiated link reserves one id for Protobuf controls.
import { fromBinary, fromJson, toBinary, toJson, type JsonValue } from '@bufbuild/protobuf'
import { BinaryReader } from '@bufbuild/protobuf/wire'
import { decode, fromValue, MAX_BYTES } from '../../api/protobuf'
import {
  BridgeClientControlSchema,
  BridgeServerControlSchema,
} from '../../fed/gen/rchat/p2p/v1/bridge_pb'

export const BRIDGE_HEADER = 'x-rchat-bridge'
export const BRIDGE_PROTOCOL = 'rchat.bridge.v1'
export const CONTROL_PIPE = 0xffffffff

export function encodeControl(message: Record<string, unknown>): Uint8Array<ArrayBuffer> | null {
  const { op, ...fields } = message
  if (typeof op !== 'string') return null
  // Only an explicit empty publication list may clear the instance's rooms.
  if (op === 'rooms' && !Array.isArray(fields.rooms)) return null
  try {
    const dynamic = op === 'answer' ? 'data' : op === 'vrtc' ? 'payload' : null
    if (dynamic) delete fields[dynamic]
    const frame = fromJson(BridgeClientControlSchema, { [op]: fields } as JsonValue)
    if (!frame.body.case) return null
    if (frame.body.case === 'answer' && message.data !== undefined)
      frame.body.value.data = fromValue(message.data)
    if (frame.body.case === 'vrtc') frame.body.value.payload = fromValue(message.payload)
    const payload = toBinary(BridgeClientControlSchema, frame)
    if (payload.length + 4 > MAX_BYTES) return null
    const out = new Uint8Array(payload.length + 4)
    new DataView(out.buffer).setUint32(0, CONTROL_PIPE)
    out.set(payload, 4)
    return out
  } catch {
    // A newer field can still travel intact as text.
    return null
  }
}

export function decodeControl(data: Uint8Array): unknown {
  if (data.length < 5 || data.length > MAX_BYTES) return null
  if (new DataView(data.buffer, data.byteOffset, 4).getUint32(0) !== CONTROL_PIPE) return null
  try {
    const bytes = data.subarray(4)
    const reader = new BinaryReader(bytes)
    const [op, type] = reader.tag()
    if (type !== 2) return null
    const body = new BinaryReader(reader.bytes())
    if (reader.pos !== reader.len) return null
    // Bound the only repeated field and the embedded document before the
    // generated decoder can allocate lists for a malformed message.
    let links = 0
    let payload: unknown
    if (op === 26 || op === 25) {
      while (body.pos < body.len) {
        const [tag, kind] = body.tag()
        if (op === 26 && tag === 2 && ++links > 50) return null
        if (op === 25 && tag === 4) {
          if (kind !== 2 || payload !== undefined) return null
          payload = decode(body.bytes())
        } else body.skip(kind, tag, 4)
      }
    }
    const frame = fromBinary(BridgeServerControlSchema, bytes, {
      readUnknownFields: false,
      recursionLimit: 4,
    })
    if (!frame.body.case) return null
    if (frame.body.case === 'vrtc') {
      if (payload === undefined) return null
      const { room, g, to } = frame.body.value
      return { op: 'vrtc', room, g, to, payload }
    }
    const json = toJson(BridgeServerControlSchema, frame, {
      alwaysEmitImplicit: true,
      useProtoFieldName: true,
    }) as Record<string, Record<string, unknown>>
    const fields = json[frame.body.case]
    for (const key of ['n', 'answer']) {
      if (!(key in fields)) continue
      const n = Number(fields[key])
      if (!Number.isSafeInteger(n)) return null
      fields[key] = n
    }
    return { op: frame.body.case, ...fields }
  } catch {
    return null
  }
}
