import type { Schema } from '../schema'
import { readJson, writeJson } from './masks'
import { decode, encodeBody, isProtobuf, MEDIA_TYPE, readProtobuf } from './protobuf'

// A format choice belongs to one API root. Never repeat an operation to negotiate.
export class ApiFormat {
  protobuf = false

  observe(response: Response, asked = true) {
    if (response.redirected) return
    if (response.status === 415) this.protobuf = false
    else if (asked && isProtobuf(response)) this.protobuf = true
  }
}

export function requestBody(
  headers: Record<string, string>,
  value: unknown,
  protobuf: boolean,
  keepalive = false
) {
  const wire = protobuf ? encodeBody(value) : null
  if (wire && (!keepalive || wire.length <= 65536)) {
    headers['Content-Type'] = MEDIA_TYPE
    return wire
  }
  headers['Content-Type'] = 'application/json'
  return writeJson(value)
}

export const readDocument = async (response: Response): Promise<unknown> =>
  isProtobuf(response) ? readProtobuf(response) : readJson(await response.text())

// Callers that require an exact type and a smaller limit check their response
// before reading any bytes. The decoded document must also fit that budget.
export const isDocument = (response: Response) =>
  isProtobuf(response) ||
  response.headers.get('content-type')?.split(';', 1)[0].trim().toLowerCase() === 'application/json'

export function parseDocument<T>(
  response: Response,
  bytes: Uint8Array,
  limit: number,
  schema: Schema<T>
): T | null {
  if (!isDocument(response) || bytes.length > limit) return null
  try {
    const binary = isProtobuf(response)
    const value = binary ? decode(bytes, true, limit) : readJson(new TextDecoder().decode(bytes))
    if (binary && new TextEncoder().encode(writeJson(value)).length > limit) return null
    const result = schema.parse(value)
    return result.ok ? result.value : null
  } catch {
    return null
  }
}
