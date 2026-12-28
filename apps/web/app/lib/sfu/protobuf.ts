import { create, fromBinary, toBinary, type MessageInitShape } from '@bufbuild/protobuf'
import { BinaryReader, WireType } from '@bufbuild/protobuf/wire'
import { fromBase64Url, toBase64Url } from '../bytes'
import {
  ClientFrameSchema,
  Quality as WireQuality,
  ServerFrameSchema,
  Source,
  TargetSchema,
} from '../fed/gen/rchat/sfu/v1/sfu_pb'
import type { Layers, Quality, SfuTargetJson, SocketLike } from './client'
import { TRACKS_MAX } from './subscriptions'

export const SFU_PROTOCOL = 'rchat.sfu.v1'

type Binding = { sid: number; track: string; mid: string | null }
export type SfuCommand =
  | { type: 'auth'; token: string | null }
  | { type: 'join'; target: SfuTargetJson; sdp: string; subscriptions: boolean }
  | { type: 'answer'; sdp: string }
  | { type: 'offer'; sdp: string; bindings: Binding[] }
  | { type: 'leave' }
  | ({ type: 'layers' } & Layers)

const quality: Record<Quality, WireQuality> = {
  off: WireQuality.OFF,
  l: WireQuality.LOW,
  m: WireQuality.MEDIUM,
  h: WireQuality.HIGH,
}

function id(value: number) {
  if (!Number.isSafeInteger(value) || value <= 0) throw new Error('Invalid media ID')
  return BigInt(value)
}

function target(value: SfuTargetJson): MessageInitShape<typeof TargetSchema> {
  switch (value.kind) {
    case 'voice':
      return { kind: { case: 'channelId', value: id(value.channel_id) } }
    case 'dm':
      return { kind: { case: 'dmId', value: id(value.dm_id) } }
    case 'p2p': {
      const rid = fromBase64Url(value.rid)
      if (rid.length !== 32 || toBase64Url(rid) !== value.rid) throw new Error('Invalid media room')
      return { kind: { case: 'rid', value: rid } }
    }
  }
}

function command(frame: SfuCommand): MessageInitShape<typeof ClientFrameSchema>['kind'] {
  switch (frame.type) {
    case 'auth':
      return { case: 'auth', value: { token: frame.token ?? undefined } }
    case 'join':
      return {
        case: 'join',
        value: { target: target(frame.target), sdp: frame.sdp, subscriptions: frame.subscriptions },
      }
    case 'answer':
      return { case: 'answer', value: { sdp: frame.sdp } }
    case 'offer':
      return {
        case: 'offer',
        value: {
          sdp: frame.sdp,
          bindings: frame.bindings.map(({ sid, track, mid }) => {
            if (!mid) throw new Error('Missing receiver MID')
            return { sid: id(sid), track, mid }
          }),
        },
      }
    case 'leave':
      return { case: 'leave', value: {} }
    case 'layers':
      return {
        case: 'layers',
        value: {
          last: frame.last === undefined ? undefined : BigInt(frame.last),
          rest: quality[frame.rest],
          want: frame.want.map(({ sid, q, screen }) => ({ sid: id(sid), q: quality[q], screen })),
        },
      }
  }
}

// The restricted federation port and legacy sockets still take text. The
// negotiated protocol is fixed for the entire connection, starting at auth.
export function sendSfuFrame(ws: Pick<SocketLike, 'send' | 'protocol'>, frame: SfuCommand) {
  ws.send(
    ws.protocol === SFU_PROTOCOL
      ? toBinary(ClientFrameSchema, create(ClientFrameSchema, { kind: command(frame) }))
      : JSON.stringify(frame)
  )
}

const source = {
  [Source.UNSPECIFIED]: undefined,
  [Source.AUDIO]: 'audio',
  [Source.CAMERA]: 'camera',
  [Source.SCREEN]: 'screen',
  [Source.SCREEN_AUDIO]: 'screen_audio',
}

// Bound allocations before decoding. An empty track takes only two wire
// bytes, and repeated groups on the same frame can merge during decoding.
function bounded(data: Uint8Array) {
  let tracks = TRACKS_MAX
  let errorBytes = 64 * 1024
  const reader = new BinaryReader(data)
  while (reader.pos < reader.len) {
    const [tag, type] = reader.tag()
    if (tag === 6 && type === WireType.LengthDelimited) {
      const group = new BinaryReader(reader.bytes())
      while (group.pos < group.len) {
        const [field, wire] = group.tag()
        if (field === 1 && --tracks < 0) return false
        group.skip(wire, field, 0)
      }
    } else if (tag === 7 && type === WireType.LengthDelimited) {
      // Refusals have no SDP and fit inside the fixed part of the frame
      // allowance. Bound the reason's optional list of field problems too.
      errorBytes -= reader.bytes().length
      if (errorBytes < 0) return false
    } else reader.skip(type, tag, 0)
  }
  return true
}

// Normalize both encodings before applying the same SID, text and track
// validation in readSfuFrame. No unknown enum can become a valid source.
export function binarySfuFrame(data: unknown, max: number): Record<string, unknown> | null {
  if (!(data instanceof ArrayBuffer) || data.byteLength > max) return null
  try {
    const bytes = new Uint8Array(data)
    if (!bounded(bytes)) return null
    const { kind } = fromBinary(ServerFrameSchema, bytes, {
      readUnknownFields: false,
    })
    const { value, case: type } = kind
    switch (type) {
      case 'joined':
        return { type, sid: Number(value.sid), sdp: value.sdp, subscriptions: value.subscriptions }
      case 'offer':
      case 'answer':
        return { type, sdp: value.sdp }
      case 'peer':
        return {
          type,
          sid: Number(value.sid),
          user: value.user ?? null,
          subscriptions: value.subscriptions,
        }
      case 'gone':
        return { type, sid: Number(value.sid) }
      case 'subscriptions':
        if (value.tracks.length > TRACKS_MAX) return null
        return {
          type,
          tracks: value.tracks.map(t => ({
            sid: Number(t.sid),
            track: t.track,
            source: source[t.source],
          })),
        }
      case 'error':
        return { type, message: value.message, reason: value.reason }
      case 'left':
        return { type }
      default:
        return null
    }
  } catch {
    return null
  }
}
