import type { DataConnection } from 'peerjs'
import { decode, encode } from './api/protobuf'
import { isRecord } from './bytes'
import { readSources, type MediaSources } from './media_watch'

// The first get and camera announcement double as capability offers. PeerJS
// still handles the signaling, reliable delivery and fragmentation.
export type FileRequest = {
  type: 'get'
  id: string
  chunked?: boolean
  acks?: boolean
  token?: string
  protobuf?: number
}

type FileControl =
  | { type: 'meta'; id: string; mime: string; size: number }
  | { type: 'chunk'; id: string; data: ArrayBuffer | Uint8Array }
  | { type: 'end'; id: string }
  | { type: 'missing'; id: string }
  | { type: 'busy'; id: string }
  | { type: 'ack'; id: string; got: number }

export type CallControl =
  | {
      type: 'cam'
      on: boolean
      share: boolean
      screen?: boolean
      muted?: boolean
      sources?: MediaSources
      protobuf?: number
    }
  | { type: 'preview'; share: string }
  | { type: 'watch'; watch: MediaSources }

type WireMsg =
  | FileRequest
  | { type: 'file'; id: string; name: string; mime: string; data: string }
  | FileControl
  | CallControl

const MAX_CONTROL = 4096

export const binaryControl = (data: unknown): data is ArrayBuffer | Uint8Array =>
  data instanceof ArrayBuffer || data instanceof Uint8Array

// Keep a chunk's header and opaque bytes together in one PeerJS packet. Only
// the header is a Document, so the bytes never become base64 or a list of nodes.
export function sendPeerControl(
  conn: DataConnection,
  msg: FileControl | CallControl,
  protobuf: boolean
) {
  if (!protobuf) return conn.send(msg.type === 'cam' ? { ...msg, protobuf: 1 } : msg)
  if (msg.type === 'chunk') return conn.send([encode({ type: 'chunk', id: msg.id }), msg.data])
  return conn.send(encode(msg))
}

export function readPeerControl(data: unknown, protobuf: boolean): WireMsg | null {
  if (!protobuf) return isRecord(data) && typeof data.type === 'string' ? (data as WireMsg) : null
  const pair = Array.isArray(data)
  const header: unknown = pair ? data[0] : data
  if (!binaryControl(header)) return null
  let msg: unknown
  try {
    msg = decode(header instanceof Uint8Array ? header : new Uint8Array(header), false, MAX_CONTROL)
  } catch {
    return null
  }
  if (!isRecord(msg)) return null
  const { type, id } = msg
  if (pair) {
    if (data.length !== 2 || !binaryControl(data[1]) || type !== 'chunk') return null
    if (typeof id !== 'string' || 'data' in msg) return null
    return { type, id, data: data[1] }
  }
  if (type === 'cam') {
    const { on, share, screen, muted } = msg
    if (typeof on !== 'boolean' || typeof share !== 'boolean') return null
    if (typeof screen !== 'boolean' || typeof muted !== 'boolean') return null
    const sources = readSources(msg.sources)
    return sources && { type, on, share, screen, muted, sources }
  }
  if (type === 'watch') {
    const watch = readSources(msg.watch)
    return watch && { type, watch }
  }
  if (type === 'preview' && typeof msg.share === 'string') return { type, share: msg.share }
  if (typeof id !== 'string') return null
  if (type === 'end' || type === 'busy' || type === 'missing') return { type, id }
  if (type === 'meta' && typeof msg.mime === 'string' && typeof msg.size === 'number')
    return { type, id, mime: msg.mime, size: msg.size }
  if (type === 'ack' && typeof msg.got === 'number') return { type, id, got: msg.got }
  return null
}
