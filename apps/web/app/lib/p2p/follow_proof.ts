// A receiving room can authenticate the original message without holding the source room.
import { isRecord } from '../bytes'
import { deviceCertOk, genesisSrv } from './acl/binding'
import { canonical } from './canonical'
import { contentMax, isEventId, sizeOf } from './content'
import { validate2, type CheckedWire2, type WireV2 } from './event_v2'
import { isKeyId } from './keys'
import { validAnnouncement } from './announcements'

import { followText, type SourceSubscription } from './follow_records'
export {
  validFollow,
  validFollower,
  type SourceSubscription,
  type SourceFollower,
} from './follow_records'
type Fields = Record<string, unknown>

export interface DeviceEvidence {
  iprev: string
  dcert: string
  rot?: WireV2[]
  // The first device of a founding identity is certified before a room id exists.
  genesis?: WireV2
}

export function certified(wire: CheckedWire2, room: string, proof: unknown): boolean {
  if (
    !isRecord(proof) ||
    typeof proof.iprev !== 'string' ||
    (proof.iprev !== '' && !isEventId(proof.iprev))
  )
    return false
  const { a, dev } = wire.ev
  if (proof.genesis !== undefined) {
    if (proof.iprev !== '' || proof.rot !== undefined) return false
    const g = validate2(proof.genesis, null)
    if (
      !g.ok ||
      g.id !== room ||
      g.wire.ev.t !== 'genesis' ||
      g.wire.ev.L !== 'a' ||
      !g.wire.c ||
      !Array.isArray(g.wire.c.owners)
    )
      return false
    return (
      g.wire.c.owners.some(
        (entry: unknown) =>
          isRecord(entry) && entry.ik === a && entry.dk === dev && entry.dcert === proof.dcert
      ) && deviceCertOk(a, genesisSrv(g.wire.c), a, dev, '', proof.dcert)
    )
  }
  let primary = a
  if (proof.rot !== undefined) {
    if (!Array.isArray(proof.rot) || proof.rot.length === 0 || proof.rot.length > 4) return false
    let previous = -1
    for (const raw of proof.rot) {
      const rot = validate2(raw, room)
      if (
        !rot.ok ||
        rot.wire.ev.L !== 'a' ||
        rot.wire.ev.t !== 'primary_rotate' ||
        rot.wire.ev.a !== a ||
        rot.wire.ev.ts < previous ||
        !rot.wire.c ||
        rot.wire.c.ik !== a ||
        !isKeyId(rot.wire.c.pcert)
      )
        return false
      // validate2 checks the stable identity's rotation signature over this primary.
      primary = rot.wire.c.pcert
      previous = rot.wire.ev.ts
    }
  }
  return deviceCertOk(primary, room, a, dev, proof.iprev, proof.dcert)
}

export interface VerifiedCopy {
  id: string
  source: CheckedWire2
  authorName: string
  publishedAt: number
}

const same = (a: unknown, b: unknown) =>
  a === undefined || b === undefined ? a === b : canonical(a) === canonical(b)

type BoundSource = Pick<SourceSubscription, 'id' | 'ch' | 'src' | 'sch'>

export function verifyCopy(fol: BoundSource, c: Fields): VerifiedCopy | null {
  if (c.f !== fol.id || c.ch !== fol.ch || sizeOf(c) > contentMax(c) || !followText(c.an, 64))
    return null
  const original = validate2(c.o, fol.src)
  if (!original.ok) return null
  const w = original.wire,
    body = w.c
  if (
    w.ev.L !== 'c' ||
    w.ev.t !== 'msg' ||
    !body ||
    body.ch !== fol.sch ||
    body.thread !== undefined ||
    !certified(w, fol.src, c.od) ||
    !same(c.body, body.body) ||
    !same(c.att, body.att)
  )
    return null
  if ((c.p === undefined) === (c.pa === undefined)) return null
  const mark = validate2(c.p ?? c.pa, fol.src)
  if (!mark.ok || !mark.wire.c) return null
  const m = mark.wire,
    fields = mark.wire.c
  if (fields.ch !== fol.sch || fields.on !== true) return null
  if (c.p !== undefined) {
    if (m.ev.L !== 'c' || m.ev.t !== 'publish' || fields.target !== original.id) return null
  } else if (
    m.ev.L !== 'a' ||
    m.ev.t !== 'annc' ||
    m.ev.ts > w.ev.ts ||
    !validAnnouncement(fields) ||
    fields.gone === true ||
    fields.auto !== true
  )
    return null
  return {
    id: original.id,
    source: w,
    authorName: c.an,
    publishedAt: c.p === undefined ? w.ev.ts : m.ev.ts,
  }
}

// Keep only the claims needed for display. The signed message and its text remain in room storage.
export interface CopyClaim {
  original: string
  room: string
  channel: string
  author: string
  device: string
  seq: number
  name: string
  published: number
  mark: string
}

export interface EditClaim {
  original: string
  room: string
  channel: string
  author: string
  device: string
  seq: number
  certified: boolean
  edit: string
}

function carried(raw: unknown): { room: string; ch: string } | null {
  if (!isRecord(raw) || !isRecord(raw.ev) || !isRecord(raw.c)) return null
  return typeof raw.ev.srv === 'string' && typeof raw.c.ch === 'string'
    ? { room: raw.ev.srv, ch: raw.c.ch }
    : null
}

export function copyClaim(c: Fields): CopyClaim | undefined {
  const from = carried(c.o)
  if (!from || typeof c.f !== 'string' || typeof c.ch !== 'string') return
  const copy = verifyCopy({ id: c.f, ch: c.ch, src: from.room, sch: from.ch }, c)
  if (!copy) return
  const mark = validate2(c.p ?? c.pa, from.room)
  if (!mark.ok) return
  const ev = copy.source.ev
  return {
    original: copy.id,
    room: from.room,
    channel: from.ch,
    author: ev.a,
    device: ev.dev,
    seq: ev.seq,
    name: copy.authorName,
    published: copy.publishedAt,
    mark: mark.id,
  }
}

function signedEdit(c: Fields) {
  const from = carried(c.e)
  if (!from || sizeOf(c) > contentMax(c)) return null
  const edit = validate2(c.e, from.room)
  if (
    !edit.ok ||
    edit.wire.ev.L !== 'c' ||
    edit.wire.ev.t !== 'edit' ||
    !edit.wire.c ||
    !isEventId(edit.wire.c.target)
  )
    return null
  const w = edit.wire
  const claim: EditClaim = {
    original: String(edit.wire.c.target),
    room: from.room,
    channel: from.ch,
    author: w.ev.a,
    device: w.ev.dev,
    seq: w.ev.seq,
    certified: c.od !== undefined && certified(w, from.room, c.od),
    edit: edit.id,
  }
  return { wire: w, claim }
}
export const editClaim = (c: Fields): EditClaim | undefined => signedEdit(c)?.claim

export function editsOriginal(
  copy: Pick<CopyClaim, 'original' | 'room' | 'channel' | 'author' | 'device' | 'seq'>,
  edit: EditClaim
) {
  return (
    copy.original === edit.original &&
    copy.room === edit.room &&
    copy.channel === edit.channel &&
    copy.author === edit.author &&
    (copy.device === edit.device ? edit.seq > copy.seq : edit.certified)
  )
}

// A different device of the original author must prove its own certificate.
export function verifyFollowEdit(
  fol: SourceSubscription,
  original: VerifiedCopy,
  c: Fields
): CheckedWire2 | null {
  if (c.f !== fol.id || c.ch !== fol.ch) return null
  const edit = signedEdit(c)
  if (!edit) return null
  const ev = original.source.ev
  return editsOriginal(
    {
      original: original.id,
      room: fol.src,
      channel: fol.sch,
      author: ev.a,
      device: ev.dev,
      seq: ev.seq,
    },
    edit.claim
  )
    ? edit.wire
    : null
}
