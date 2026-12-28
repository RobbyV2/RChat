// A WebSocket message is one generated frame. This adapter only translates
// the existing snake_case client view. The usual validators still run after it.
import {
  fromBinary,
  fromJson,
  isMessage,
  toBinary,
  toJson,
  type JsonValue,
} from '@bufbuild/protobuf'
import {
  isReflectList,
  isReflectMap,
  isReflectMessage,
  reflect,
  type ReflectMessage,
} from '@bufbuild/protobuf/reflect'
import { MASKS, readJson } from './api/masks'
import { fromValue, toValue } from './api/protobuf'
import { isRecord } from './bytes'
import { DocumentSchema } from './fed/gen/rchat/api/v1/api_pb'
import { ClientFrameSchema } from './fed/gen/rchat/realtime/v1/client_pb'
import { ExtensionObjectSchema } from './fed/gen/rchat/realtime/v1/records_pb'
import { ServerFrameSchema } from './fed/gen/rchat/realtime/v1/server_pb'

export const WS_PROTOCOL = 'rchat.protobuf.v1'
export const WS_MESSAGE_MAX = 64 * 1024

export function sendCommand(socket: WebSocket, text: string) {
  const bytes = socket.protocol === WS_PROTOCOL && encodeCommand(text)
  socket.send(bytes && bytes.length < WS_MESSAGE_MAX ? bytes : text)
}

export function encodeCommand(text: string): Uint8Array<ArrayBuffer> | null {
  try {
    const raw = readJson(text)
    if (!isRecord(raw) || typeof raw.type !== 'string') return null
    const { type, ...fields } = raw
    if (type === 'voice_stage' && isRecord(fields.action)) {
      const { action, ...args } = fields.action
      if (typeof action !== 'string') return null
      fields.action = { [action]: args }
    }
    if (type === 'p2p_hosting' && isRecord(fields.relays)) {
      fields.relays = Object.fromEntries(
        Object.entries(fields.relays).map(([id, values]) => [id, { values }])
      )
    }
    for (const key of ['payload', 'msg']) {
      if (key in fields) {
        if (!isRecord(fields[key])) return null
        fields[key] = { body: toJson(DocumentSchema, fromValue(fields[key])) }
      }
    }
    const frame = fromJson(ClientFrameSchema, { [type]: fields } as JsonValue)
    return frame.command.case ? toBinary(ClientFrameSchema, frame) : null
  } catch {
    // An extension the schema doesn't know must travel intact as text.
    return null
  }
}

function fieldValue(name: string, value: unknown): unknown {
  if (isReflectMessage(value)) return clientView(value)
  if (isReflectList(value)) return Array.from(value, item => fieldValue(name, item))
  if (isReflectMap(value)) return Object.fromEntries(value)
  if (typeof value !== 'bigint' || MASKS.has(name)) return value
  const n = Number(value)
  if (!Number.isSafeInteger(n)) throw new RangeError('Unsafe event integer')
  return n
}

function clientView(record: ReflectMessage): unknown {
  if (isMessage(record.message, ExtensionObjectSchema)) {
    const body = record.message.body
    const value = body && toValue(body, true)
    if (!isRecord(value)) throw new Error('Invalid event extension')
    return value
  }
  // Both the event and an error's refused request are tagged unions.
  if (record.oneofs.length) {
    const field = record.oneofCase(record.oneofs[0])
    if (!field) return undefined
    const body = fieldValue(field.name, record.get(field))
    if (!isRecord(body)) return undefined
    return { type: field.name, ...body }
  }
  const out: Record<string, unknown> = {}
  for (const field of record.fields) {
    if ((field.proto.proto3Optional || field.fieldKind === 'message') && !record.isSet(field))
      continue
    out[field.name] = fieldValue(field.name, record.get(field))
  }
  const name = record.desc.name
  // A wrapper preserves the distinction between absent and explicitly empty.
  if (name.endsWith('List')) return out.values
  if (name === 'NullableNumber') return out.value ?? null
  if (name === 'JoinPause') out.until ??= null
  if (name === 'PlacementChangedEvent') out.group ??= null
  return out
}

export function decodeEvent(bytes: Uint8Array): unknown {
  const frame = fromBinary(ServerFrameSchema, bytes, { readUnknownFields: false })
  return clientView(reflect(ServerFrameSchema, frame))
}

export function readSocket(socket: WebSocket, data: unknown): unknown {
  if (typeof data === 'string') return readJson(data)
  if (socket.protocol !== WS_PROTOCOL || !(data instanceof ArrayBuffer)) return undefined
  return decodeEvent(new Uint8Array(data))
}
