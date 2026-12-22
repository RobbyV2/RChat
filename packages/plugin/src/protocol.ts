export const PROTOCOL_VERSION = 1
export const MAX_ENVELOPE_BYTES = 1024 * 1024
export const MAX_PART_BYTES = 8 * 1024 * 1024

export type PluginPart = Uint8Array
export interface PluginEnvelope {
  readonly op: string
  readonly id: number
  readonly body: unknown
  readonly parts: readonly PluginPart[]
}

export class ProtocolError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'ProtocolError'
  }
}

const encoder = new TextEncoder()
const decoder = new TextDecoder('utf-8', { fatal: true })

const writeU32 = (view: DataView, offset: number, value: number) => view.setUint32(offset, value)
const readU32 = (view: DataView, offset: number) => view.getUint32(offset)

export function encodeEnvelope(envelope: PluginEnvelope): Uint8Array {
  if (!Number.isSafeInteger(envelope.id) || envelope.id < 0)
    throw new ProtocolError('invalid message id')
  if (!/^[a-z][a-z0-9_.-]{0,63}$/.test(envelope.op)) throw new ProtocolError('invalid operation')
  const op = encoder.encode(envelope.op)
  const json = encoder.encode(JSON.stringify(envelope.body ?? null))
  if (op.length > 64 || json.length > MAX_ENVELOPE_BYTES)
    throw new ProtocolError('message is too large')
  const parts = envelope.parts ?? []
  if (parts.length > 64) throw new ProtocolError('too many message parts')
  const partBytes = parts.reduce((sum, part) => {
    if (part.byteLength > MAX_PART_BYTES) throw new ProtocolError('message part is too large')
    return sum + part.byteLength
  }, 0)
  const size = 1 + 1 + 4 + 4 + 2 + op.length + json.length + parts.length * 4 + partBytes
  if (size > MAX_ENVELOPE_BYTES + partBytes) throw new ProtocolError('envelope is too large')
  const out = new Uint8Array(size)
  const view = new DataView(out.buffer)
  let at = 0
  out[at++] = PROTOCOL_VERSION
  out[at++] = op.length
  writeU32(view, at, envelope.id)
  at += 4
  writeU32(view, at, json.length)
  at += 4
  view.setUint16(at, parts.length)
  at += 2
  out.set(op, at)
  at += op.length
  out.set(json, at)
  at += json.length
  for (const part of parts) {
    writeU32(view, at, part.byteLength)
    at += 4
    out.set(part, at)
    at += part.byteLength
  }
  return out
}

export function decodeEnvelope(bytes: Uint8Array): PluginEnvelope {
  if (bytes.byteLength < 12 || bytes.byteLength > MAX_ENVELOPE_BYTES + 64 * MAX_PART_BYTES)
    throw new ProtocolError('invalid envelope size')
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  let at = 0
  if (bytes[at++] !== PROTOCOL_VERSION) throw new ProtocolError('unsupported protocol version')
  const opLength = bytes[at++]
  const id = readU32(view, at)
  at += 4
  const jsonLength = readU32(view, at)
  at += 4
  const partCount = view.getUint16(at)
  at += 2
  if (opLength > 64 || partCount > 64 || at + opLength + jsonLength > bytes.byteLength)
    throw new ProtocolError('invalid envelope header')
  const op = decoder.decode(bytes.subarray(at, at + opLength))
  at += opLength
  if (!/^[a-z][a-z0-9_.-]{0,63}$/.test(op)) throw new ProtocolError('invalid operation')
  let body: unknown
  try {
    body = JSON.parse(decoder.decode(bytes.subarray(at, at + jsonLength)))
  } catch {
    throw new ProtocolError('invalid message body')
  }
  at += jsonLength
  const parts: Uint8Array[] = []
  for (let i = 0; i < partCount; i++) {
    if (at + 4 > bytes.byteLength) throw new ProtocolError('invalid message part')
    const length = readU32(view, at)
    at += 4
    if (length > MAX_PART_BYTES || at + length > bytes.byteLength)
      throw new ProtocolError('invalid message part')
    parts.push(bytes.slice(at, at + length))
    at += length
  }
  if (at !== bytes.byteLength) throw new ProtocolError('trailing envelope bytes')
  return { op, id, body, parts }
}
