// No extension of gvoice's fixed signed projection. Each stage message binds the
// room and channel, and carries the originating device through every relay.
import { isRecord } from '../bytes'
import { sha256 } from '../crypto/hash'
import { b64u, bytesOf, canonicalBytes, isInt } from './canonical'
import { signTagged, verifyTagged } from './keys'
import { badSignature, malformed } from './strike'
import type { Message } from './frames'
import { ROOM_SID, type StageRecord, type RecKind } from './stage_records'

const RECORD = 'rchat-p2p-stage3\0'
const PRESENT = 'rchat-p2p-present2\0'
const ACCEPT = 'rchat-p2p-accept1\0'
export const BATCH = 16
export const MAX_VERSION = 0x7fff_ffff

type Signer = { dk: string; sk: Uint8Array }
export type Body = Omit<StageRecord, 'id' | 'arrival'>
export interface SignedRecord {
  rec: Body
  dk: string
  sig: string
}
export interface HeldRecord {
  record: StageRecord
  signed: SignedRecord
}
export type Channel = { room: string; ch: string }
type Stamp = Channel & { ik: string; sid: string; dk: string; n: number }
type Presence = Stamp & { t: 'gpresent'; hand: boolean; dg: string }
type Acceptance = Stamp & { t: 'gaccept'; inv: string }
export type SignedStatus = (Presence | Acceptance) & { sig: string }

const key = (x: unknown, size = 32): x is string =>
  typeof x === 'string' && x.length === Math.ceil((size * 4) / 3) && !!bytesOf(x, size)
export const sessionId = (sid: unknown): sid is string =>
  sid === ROOM_SID || key(sid, 16) || key(sid)
const kinds: readonly RecKind[] = [
  'start',
  'end',
  'topic',
  'on',
  'up',
  'down',
  'invite',
  'spot',
  'lower',
  'mute',
  'unmute',
  'keepout',
  'allow',
]

export function stageTopic(topic: unknown): topic is string {
  return (
    typeof topic === 'string' &&
    topic.length <= 240 &&
    !!topic.trim() &&
    topic.isWellFormed() &&
    topic.normalize('NFC') === topic &&
    !/\p{Cc}/u.test(topic) &&
    Array.from(topic).length <= 120
  )
}

function tile(value: unknown): value is string {
  return typeof value === 'string' && key(value.endsWith(':screen') ? value.slice(0, -7) : value)
}

function bodyOf(raw: unknown): Body | null {
  if (!isRecord(raw) || typeof raw.kind !== 'string') throw malformed('stage record')
  const kind = kinds.find(k => k === raw.kind)
  if (!kind) return null
  const { by, sid, n, at, v, ap, to, on, topic, keys, until } = raw
  const room = ['mute', 'unmute', 'keepout', 'allow'].includes(kind)
  if (
    !key(by) ||
    !sessionId(sid) ||
    (sid === ROOM_SID) !== room ||
    !isInt(n) ||
    !isInt(at) ||
    !isInt(v) ||
    v > MAX_VERSION ||
    (v === 0) !== (kind === 'start' || kind === 'end') ||
    !Array.isArray(ap) ||
    !ap.length ||
    ap.length > 10 ||
    !ap.every(x => key(x)) ||
    new Set(ap).size !== ap.length
  )
    throw malformed('stage record')
  const rec: Body = { by, sid, n, at, v, ap, kind }
  if (room || ['up', 'invite', 'down', 'lower'].includes(kind)) {
    if (!key(to)) throw malformed('stage target')
    rec.to = to
  }
  if (kind === 'start' || kind === 'topic') {
    if (!stageTopic(topic)) throw malformed('stage topic')
    rec.topic = topic
  }
  if (kind === 'start' || kind === 'on') {
    if (typeof on !== 'boolean') throw malformed('stage live')
    rec.on = on
  }
  if (kind === 'spot') {
    if (!Array.isArray(keys) || keys.length > 4 || !keys.every(tile))
      throw malformed('stage spotlight')
    rec.keys = keys
  }
  if (kind === 'keepout' || (kind === 'mute' && until != null)) {
    if (!isInt(until, at + 1) || until > at + 86_400_000) throw malformed('stage duration')
    rec.until = until
  } else if (kind === 'mute' && until === null) rec.until = null
  return rec
}

function recordBody({ room, ch }: Channel, dk: string, rec: Body) {
  return { room, ch, dk, rec }
}

function held(at: Channel, signed: SignedRecord): HeldRecord {
  const id = b64u(sha256(canonicalBytes(recordBody(at, signed.dk, signed.rec))))
  return { record: { ...signed.rec, id }, signed }
}

export function signRecord(at: Channel, rec: Body, signer: Signer) {
  const value = bodyOf(rec)
  if (!value) throw malformed('stage kind')
  const dk = signer.dk
  return held(at, { rec: value, dk, sig: signTagged(signer.sk, RECORD, recordBody(at, dk, value)) })
}

export function readRecords(
  at: Channel,
  rows: unknown,
  device: (ik: string, dk: string) => boolean
) {
  if (!Array.isArray(rows) || rows.length === 0 || rows.length > BATCH) throw malformed('gstage')
  const out: HeldRecord[] = []
  for (const row of rows) {
    if (!isRecord(row)) throw malformed('gstage')
    const rec = bodyOf(row.rec)
    if (!rec) continue
    const { dk, sig, ik } = row
    if (!key(dk) || !key(sig, 64) || (ik !== undefined && ik !== rec.by)) throw malformed('gstage')
    if (!device(rec.by, dk)) continue
    if (!verifyTagged(dk, RECORD, recordBody(at, dk, rec), sig)) throw badSignature('gstage')
    out.push(held(at, { rec, dk, sig }))
  }
  return out
}

export function signStatus(body: Presence | Acceptance, signer: Signer): SignedStatus {
  return { ...body, sig: signTagged(signer.sk, body.t === 'gpresent' ? PRESENT : ACCEPT, body) }
}

export function readStatus(m: Message, from: string, at: Channel): SignedStatus {
  const { n, sid, sig, dk, hand, dg, inv } = m
  const ik = m.ik === undefined ? from : m.ik
  if (!key(ik) || !key(dk) || !key(sig, 64) || !sessionId(sid) || !isInt(n)) throw malformed(m.t)
  const stamp = { room: at.room, ch: at.ch, ik, sid, n, dk }
  let body: Presence | Acceptance
  if (m.t === 'gpresent') {
    if (typeof hand !== 'boolean' || !key(dg, 8)) throw malformed('gpresent')
    body = { ...stamp, t: 'gpresent', hand, dg }
  } else {
    if (!key(inv) || sid === ROOM_SID) throw malformed('gaccept')
    body = { ...stamp, t: 'gaccept', inv }
  }
  if (!verifyTagged(dk, body.t === 'gpresent' ? PRESENT : ACCEPT, body, sig))
    throw badSignature(m.t)
  return { ...body, sig }
}

export function channelOf(m: Message): Channel {
  if (!key(m.room) || !key(m.ch, 8)) throw malformed('stage channel')
  return { room: m.room, ch: m.ch }
}
