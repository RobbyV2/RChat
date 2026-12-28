import {
  create,
  fromBinary,
  ScalarType,
  toBinary,
  type DescField,
  type DescMessage,
  type MessageInitShape,
} from '@bufbuild/protobuf'
import { BinaryReader, WireType } from '@bufbuild/protobuf/wire'
import { isRecord } from '../bytes'
import { PeerFrameSchema, RecipientField } from '../fed/gen/rchat/p2p/v1/peer_pb'
import { b64u, canonicalBytes, fromB64u, parseCanonicalBytes } from './canonical'
import type { Message } from './frames'

// The descriptor supplies the oneof, scalar types, list shapes and field
// numbers. Alias only the names that differ from the existing peer handlers.
// Neither the type string nor the property names cross the wire.
const names: Record<string, Record<string, string>> = {
  Rekey: { handshake: 'h' },
  Picture: { small: 's', large: 'l', animation: 'a' },
  Profile: { picture: 'pic', reply_preference: 'rpref' },
  Devices: { certificates: 'certs', revocations: 'revs' },
  Verification: { nonce: 'n' },
  Sas: { transaction: 'txn', step: 'f' },
  SasStep: {
    transaction: 'txn',
    responder_key: 'B_eph_pub',
    initiator_key: 'A_eph_pub',
    account_mac: 'aek',
    device_mac: 'device',
  },
  LetterBundle: { snapshot_start: 'snapshotStart', snapshot_more: 'snapshotMore' },
  SignedEvent: {
    core: 'ev',
    content: 'c',
    device_signature: 'sig',
    identity_signature: 'isig',
    identity_key: 'ikh',
  },
  Heads: {
    digest: 'hd',
    heads_added: 'ha',
    heads_removed: 'hr',
    state_added: 'sa',
    state_removed: 'sr',
  },
  Want: { have_filter: 'hf' },
  Events: { events: 'evs' },
  Push: { event: 'ev' },
  IdRange: { fingerprint: 'fp' },
  CheckpointPart: { count: 'n' },
  Presence: { online: 'on' },
  PresenceDelta: { online: 'on' },
  SignedPresence: { online: 'on' },
  ChannelTyping: { channel: 'ch', identity: 'ik' },
  BlobHas: { hashes: 'hs' },
  BlobMetadata: { hash: 'h' },
  BlobMeta: { hash: 'h' },
  BlobMetaAnswer: { hash: 'h' },
  BlobBlock: { hash: 'h' },
  BlobRefusal: { hash: 'h', reason: 'why' },
  PostImage: { mime: 'type' },
  Rtc: { guest: 'g' },
  RtcTarget: { room: 'p2pRoom', channel: 'ch' },
  RtcPayload: { frame_key: 'fk' },
  Description: { kind: 'type' },
  Candidate: {
    sdp_mid: 'sdpMid',
    sdp_mline_index: 'sdpMLineIndex',
    username_fragment: 'usernameFragment',
  },
  FrameKey: { key: 'k' },
  Voice: {
    channel: 'ch',
    stamp: 'n',
    identity: 'ik',
    device: 'dk',
    signature: 'sig',
    audio: 'aud',
    visual: 'vid',
  },
  VoiceAudio: { muted: 'm', deafened: 'd', signature: 'sig' },
  VoiceVideo: { camera: 'c', screen: 's', signature: 'sig' },
  VoiceSeat: { signature: 'sig' },
  VoiceSfu: { signature: 'sig' },
  VoiceRefusal: { channel: 'ch' },
  Guest: { channel: 'ch', guest: 'g', stamp: 'n', hushed: 'h' },
  VoiceKey: { channel: 'ch', key: 'k' },
  Stage: { channel: 'ch', records: 'recs' },
  StageRecord: { record: 'rec', device: 'dk', signature: 'sig' },
  Present: {
    channel: 'ch',
    identity: 'ik',
    device: 'dk',
    stamp: 'n',
    digest: 'dg',
    signature: 'sig',
  },
  StagePull: { channel: 'ch' },
  Accept: {
    channel: 'ch',
    identity: 'ik',
    device: 'dk',
    stamp: 'n',
    invitation: 'inv',
    signature: 'sig',
  },
  Join: { password_key: 'pw' },
  PasswordSettings: { memory: 'm', iterations: 't', parallelism: 'p' },
  Admission: { event: 'ev', password: 'pw' },
  Invite: { picture: 'pic', event: 'ev' },
  Bundle: { genesis: 'g' },
  Certificate: { device_certificate: 'dcert' },
  BundleAnswer: { bundle: 'b' },
  TransferAnswer: { successor: 'g' },
  Cosign: { successor: 'g' },
  CosignAnswer: { signature: 'sig' },
  ReportSubject: { channel: 'ch', identity: 'ik' },
  Onboarding: { version: 'v' },
}

// The handler distinguishes a null content stub, cursor or idle source
// from an absent property. Other absent fields stay absent.
const nullable: Record<string, string[]> = {
  SignedEvent: ['c'],
  IdRange: ['hi'],
  ReadPosts: ['id', 'before'],
  PostPage: ['next'],
  Post: ['edited'],
  Sources: ['camera', 'screen'],
}

const tuples = new Set(['PictureFile', 'PresenceEntry', 'SignedClaim'])
const variants = new Map(PeerFrameSchema.fields.map(f => [f.name, f]))

export class InvalidPeerFrame extends Error {}

function invalid(): never {
  throw new InvalidPeerFrame('Invalid P2P protobuf message')
}

function record(x: unknown) {
  return isRecord(x) ? x : invalid()
}

function item(field: DescField, value: unknown, sending: boolean): unknown {
  if (field.message) return convert(field.message, value, sending)
  if (field.enum) {
    // Blind-copy delivery is a distinct case. Never turn an unrecognized
    // enum value into permission to pass a letter to a third party.
    if (sending) {
      if (value === 'to') return RecipientField.TO
      if (value === 'cc') return RecipientField.CC
      if (value === 'bcc') return RecipientField.BCC
    } else {
      if (value === RecipientField.TO) return 'to'
      if (value === RecipientField.CC) return 'cc'
      if (value === RecipientField.BCC) return 'bcc'
    }
    return invalid()
  }
  switch (field.scalar) {
    case ScalarType.BYTES:
      if (sending) return typeof value === 'string' ? fromB64u(value) : invalid()
      return value instanceof Uint8Array ? b64u(value) : invalid()
    case ScalarType.UINT64: {
      const n = sending ? value : Number(value)
      if (typeof n !== 'number' || !Number.isSafeInteger(n) || n < 0) return invalid()
      return sending ? BigInt(n) : n
    }
    case ScalarType.UINT32:
      return typeof value === 'number' &&
        Number.isInteger(value) &&
        value >= 0 &&
        value <= 0xffffffff
        ? value
        : invalid()
    case ScalarType.BOOL:
      return typeof value === 'boolean' ? value : invalid()
    case ScalarType.STRING:
      return typeof value === 'string' && value.isWellFormed() ? value : invalid()
    default:
      return invalid()
  }
}

function mapped(field: DescField, value: unknown, sending: boolean) {
  const one = (v: unknown) => item(field, v, sending)
  if (field.fieldKind === 'list') return Array.isArray(value) ? value.map(one) : invalid()
  if (field.fieldKind === 'map')
    return Object.fromEntries(Object.entries(record(value)).map(([k, v]) => [k, one(v)]))
  return one(value)
}

function convert(desc: DescMessage, value: unknown, sending: boolean): unknown {
  const { name, fields } = desc
  if (name === 'CanonicalRecord') {
    if (sending) return { preimage: canonicalBytes(value) }
    const bytes = record(value).preimage
    // TextDecoder strips an initial UTF-8 BOM, which is not canonical.
    if (!(bytes instanceof Uint8Array) || bytes[0] === 0xef) return invalid()
    return parseCanonicalBytes(bytes)
  }
  if (name === 'Cosignature') {
    if (sending) {
      if (typeof value === 'string') return { signature: fromB64u(value) }
      const { s, k } = record(value)
      return { signature: item(fields[0], s, true), identityKey: item(fields[1], k, true) }
    }
    const { signature, identityKey } = record(value)
    const s = item(fields[0], signature, false)
    return identityKey === undefined ? s : { s, k: item(fields[1], identityKey, false) }
  }
  if (name === 'TextList' || name === 'ByteList' || name === 'Application') {
    const field = fields[0]
    return sending
      ? { [field.localName]: mapped(field, value, true) }
      : mapped(field, record(value)[field.localName], false)
  }
  if (tuples.has(name)) {
    if (!sending) return fields.map(f => item(f, record(value)[f.localName], false))
    if (!Array.isArray(value) || value.length !== fields.length) return invalid()
    return Object.fromEntries(fields.map((f, i) => [f.localName, item(f, value[i], true)]))
  }
  let source = record(value)
  // Browser descriptions and candidates can expose their public fields via toJSON.
  if (
    sending &&
    (name === 'Description' || name === 'Candidate') &&
    typeof source.toJSON === 'function'
  )
    source = record(source.toJSON())
  const result: Record<string, unknown> = {}
  for (const field of fields) {
    const key = names[name]?.[field.name] ?? field.name
    const v = source[sending ? key : field.localName]
    if (v === undefined || v === null) {
      if (!sending && nullable[name]?.includes(key)) result[key] = null
      else if (sending && !field.proto.proto3Optional && field.fieldKind !== 'message')
        return invalid()
      continue
    }
    result[sending ? field.localName : key] = mapped(field, v, sending)
  }
  return result
}

// No JSON intermediary. Each generated case is built from its own descriptor
// in both directions, including the binary letter objects and snapshots.
export function encodePeer(m: Message): Uint8Array<ArrayBuffer> | null {
  const field = variants.get(m.t)
  if (!field?.message) return null
  const body = { case: field.localName, value: convert(field.message, m, true) }
  const frame = create(PeerFrameSchema, { body } as MessageInitShape<typeof PeerFrameSchema>)
  return toBinary(PeerFrameSchema, frame) as Uint8Array<ArrayBuffer>
}

// Count repeated entries before the generated reader allocates any arrays.
// Bound even an input consisting entirely of empty embedded messages. The
// frame format is a single oneof field and every case is length-delimited.
function inspect(bytes: Uint8Array) {
  const reader = new BinaryReader(bytes)
  const [tag, kind] = reader.tag()
  if (kind !== WireType.LengthDelimited) return invalid()
  const body = reader.bytes()
  if (reader.pos !== reader.len) return invalid()
  const field = PeerFrameSchema.fields.find(f => f.number === tag)
  if (!field?.message) return null
  let budget = 8192
  function scan(desc: DescMessage, wire: Uint8Array, mapEntry = false) {
    const r = new BinaryReader(wire)
    while (r.pos < r.len) {
      const [num, type] = r.tag()
      if (mapEntry) {
        if (num === 2 && type === WireType.LengthDelimited) scan(desc, r.bytes())
        else r.skip(type, num)
        continue
      }
      const f = desc.fields.find(candidate => candidate.number === num)
      if ((f?.fieldKind === 'list' || f?.fieldKind === 'map') && --budget < 0) return invalid()
      if (f?.message && type === WireType.LengthDelimited)
        scan(f.message, r.bytes(), f.fieldKind === 'map')
      else r.skip(type, num)
    }
  }
  scan(field.message, body)
  return field
}

// Future cases are ignored by the session after paying the same rate cost.
export function decodePeer(bytes: Uint8Array): Message | null {
  const field = inspect(bytes)
  if (!field?.message) return null
  const { body } = fromBinary(PeerFrameSchema, bytes, { readUnknownFields: false })
  if (body.case !== field.localName) return invalid()
  return { t: field.name, ...record(convert(field.message, body.value, false)) }
}
