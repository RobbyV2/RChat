// The OpenAPI operation still determines the body type. This codec carries its
// fields across HTTP and the open-ended values in other Protobuf messages.
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { BinaryReader } from '@bufbuild/protobuf/wire'
import {
  DocumentSchema,
  NodeSchema,
  type Document,
  type Node,
} from '../fed/gen/rchat/api/v1/api_pb'
import { MASKS } from './masks'

export const MEDIA_TYPE = 'application/vnd.rchat.v1+protobuf'
export const ACCEPT = `${MEDIA_TYPE}, application/json;q=0.9`
export const MAX_BYTES = 4 << 20
const MAX_NAMES = 8192
const MAX_NODES = 65536
const MAX_DEPTH = 48

const invalid = (): never => {
  throw new SyntaxError('Invalid API document')
}

class OverLimit extends RangeError {
  constructor() {
    super('API document too large')
  }
}

const utf8 = new TextEncoder()
const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })

function integer(value: bigint): Node['value'] {
  if (value < -(1n << 63n) || value >= 1n << 64n) throw new RangeError('Integer outside API range')
  return value < 0n ? { case: 'signed', value } : { case: 'unsigned', value }
}

// Keep JSON's treatment of optional properties, arrays and toJSON (including
// Secret's refusal to serialize), without narrowing a bigint to a double.
export function fromValue(input: unknown): Document {
  const doc = create(DocumentSchema)
  const names = new Map<string, number>()
  let left = MAX_BYTES

  function bytes(s: string): Uint8Array {
    if (s.length > left) throw new OverLimit()
    // TextEncoder alone would silently replace an unpaired surrogate.
    if (/[\ud800-\udfff]/u.test(s)) invalid()
    const value = utf8.encode(s)
    left -= value.length
    if (left < 0) throw new OverLimit()
    return value
  }

  function name(key: string) {
    const known = names.get(key)
    if (known !== undefined) {
      left -= doc.names[known - 1].length
      if (left < 0) throw new OverLimit()
      return known
    }
    if (names.size === MAX_NAMES) throw new OverLimit()
    const index = doc.names.push(bytes(key))
    names.set(key, index)
    return index
  }

  function put(raw: unknown, key: string, depth: number, member: boolean): boolean {
    if (depth > MAX_DEPTH || doc.nodes.length === MAX_NODES) throw new OverLimit()
    let value = raw
    if (
      value &&
      typeof value === 'object' &&
      'toJSON' in value &&
      typeof value.toJSON === 'function'
    )
      value = value.toJSON(key)
    if (typeof value === 'undefined' || typeof value === 'function' || typeof value === 'symbol') {
      if (member) return false
      if (!depth) invalid()
      value = null
    }

    const node = create(NodeSchema)
    node.name = member ? name(key) : 0
    doc.nodes.push(node)
    if (value === null) node.value = { case: 'nullValue', value: true }
    else if (typeof value === 'boolean') node.value = { case: 'boolean', value }
    else if (typeof value === 'string') node.value = { case: 'textUtf8', value: bytes(value) }
    else if (typeof value === 'bigint') node.value = integer(value)
    else if (typeof value === 'number') {
      if (!Number.isFinite(value)) invalid()
      node.value =
        Number.isSafeInteger(value) && !Object.is(value, -0)
          ? integer(BigInt(value))
          : { case: 'number', value }
    } else if (Array.isArray(value)) {
      if (value.length > MAX_NODES - doc.nodes.length) throw new OverLimit()
      node.value = { case: 'arraySize', value: value.length }
      for (let i = 0; i < value.length; i++) put(value[i], String(i), depth + 1, false)
    } else if (typeof value === 'object') {
      let count = 0
      for (const k of Object.keys(value)) {
        if (put((value as Record<string, unknown>)[k], k, depth + 1, true)) count++
      }
      node.value = { case: 'objectSize', value: count }
    } else invalid()
    return true
  }

  put(input, '', 0, false)
  return doc
}

export function toValue(doc: Document, masks = false, limit = MAX_BYTES): unknown {
  if (doc.nodes.length > MAX_NODES || doc.names.length > MAX_NAMES) throw new OverLimit()
  if (doc.names.reduce((n, key) => n + key.length, 0) > MAX_BYTES) throw new OverLimit()
  const names = doc.names.map(key => text.decode(key))
  if (new Set(names).size !== names.length) invalid()
  let left = Math.min(limit, MAX_BYTES)
  let at = 0

  function read(depth: number, key?: string): unknown {
    const node = doc.nodes[at++]
    if (!node || depth > MAX_DEPTH || (node.name !== 0) !== (key !== undefined)) invalid()
    const part = node.value
    switch (part.case) {
      case 'nullValue':
        if (!part.value) invalid()
        return null
      case 'boolean':
        return part.value
      case 'signed':
      case 'unsigned': {
        const v = Number(part.value)
        return !Number.isSafeInteger(v) || (masks && key !== undefined && MASKS.has(key))
          ? part.value
          : v
      }
      case 'number':
        if (!Number.isFinite(part.value)) invalid()
        return part.value
      case 'textUtf8':
        left -= part.value.length
        if (left < 0) throw new OverLimit()
        return text.decode(part.value)
      case 'arraySize': {
        if (part.value > doc.nodes.length - at) invalid()
        const list: unknown[] = []
        for (let i = 0; i < part.value; i++) list.push(read(depth + 1))
        return list
      }
      case 'objectSize': {
        if (part.value > doc.nodes.length - at) invalid()
        const obj: Record<string, unknown> = {}
        for (let i = 0; i < part.value; i++) {
          const id = doc.nodes[at]?.name - 1
          const name = names[id]
          if (name === undefined || Object.hasOwn(obj, name)) invalid()
          left -= doc.names[id].length
          if (left < 0) throw new OverLimit()
          // Like JSON.parse, "__proto__" is an ordinary own property.
          Object.defineProperty(obj, name, {
            value: read(depth + 1, name),
            enumerable: true,
            configurable: true,
            writable: true,
          })
        }
        return obj
      }
      default:
        return invalid()
    }
  }

  const value = read(0)
  if (at !== doc.nodes.length) invalid()
  return value
}

export function encode(value: unknown): Uint8Array<ArrayBuffer> {
  const bytes = toBinary(DocumentSchema, fromValue(value))
  if (bytes.length > MAX_BYTES) throw new OverLimit()
  return bytes
}

// Select the legacy representation before sending a large write. Never
// resend a request just to try the other format.
export function encodeBody(value: unknown) {
  try {
    return encode(value)
  } catch (e) {
    if (e instanceof OverLimit) return null
    throw e
  }
}

export function decode(bytes: Uint8Array, masks = false, limit = MAX_BYTES): unknown {
  if (bytes.length > Math.min(limit, MAX_BYTES)) throw new OverLimit()
  // Count fields before allocating repeated nodes, even for empty submessages.
  const reader = new BinaryReader(bytes)
  let names = 0
  let nodes = 0
  while (reader.pos < reader.len) {
    const tag = reader.uint32()
    if (tag === 10) {
      names++
      reader.bytes()
    } else if (tag === 18) {
      nodes++
      // A length-delimited value must end within its own node. A malformed
      // child must never redirect the generated reader past a counted field.
      const node = new BinaryReader(reader.bytes())
      let field = node.uint32()
      if (field === 8) {
        node.uint32()
        field = node.uint32()
      }
      if (![16, 24, 32, 40, 49, 58, 64, 72].includes(field)) invalid()
      node.skip(field & 7)
      if (node.pos !== node.len) invalid()
    } else invalid()
    if (names > MAX_NAMES || nodes > MAX_NODES) throw new OverLimit()
  }
  const doc = fromBinary(DocumentSchema, bytes, { readUnknownFields: false, recursionLimit: 2 })
  // Detect duplicate singular fields (especially overwritten oneofs) and
  // unknown fields. Both generated encoders use ascending field order.
  const canonical = toBinary(DocumentSchema, doc)
  if (canonical.length !== bytes.length || !canonical.every((v, i) => v === bytes[i])) invalid()
  return toValue(doc, masks, limit)
}

export const isProtobuf = (response: Response) =>
  response.headers.get('Content-Type')?.split(';', 1)[0].trim().toLowerCase() === MEDIA_TYPE

// Content-Length can be absent, wrong or refer to the compressed body.
export async function readProtobuf(response: Response): Promise<unknown> {
  const reader = response.body?.getReader()
  if (!reader) return invalid()
  let data: Uint8Array | undefined
  let length = 0
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) return data ? decode(data.subarray(0, length), true) : invalid()
      if (!value.length) continue
      const end = length + value.length
      if (end > MAX_BYTES) {
        void reader.cancel().catch(() => {})
        throw new OverLimit()
      }
      if (!data) data = value
      else {
        if (end > data.length) {
          const grown = new Uint8Array(Math.min(MAX_BYTES, Math.max(end, data.length * 2)))
          grown.set(data.subarray(0, length))
          data = grown
        }
        data.set(value, length)
      }
      length = end
    }
  } finally {
    reader.releaseLock()
  }
}
