import { RULES_VERSION } from '../p2p/acl/rules'
import { describe, expect, test } from 'bun:test'
import { genesisBundle, signDeviceCert2 } from '../p2p/acl/binding'
import { b64u } from '../p2p/canonical'
import type { Author } from '../p2p/content'
import { buildEvent2, signRotation2, validate2 } from '../p2p/event_v2'
import { validFollow, validFollower, verifyCopy, verifyFollowEdit } from '../p2p/follow_proof'
import { keyId, newKeyPair } from '../p2p/keys'

const author = (): Author => ({ ik: newKeyPair(), dk: newKeyPair() })
const founder = author(),
  member = author(),
  sender = author()
const owner = { ik: keyId(founder.ik.pk), dk: keyId(founder.dk.pk) }
const initial = {
  rules: 2,
  nonce: b64u(new Uint8Array(16).fill(7)),
  owners: [owner],
  everyone_bits: 0,
  name: 'Town',
}
const genOwner = genesisBundle(founder.ik, owner.dk, initial)
const genesis = buildEvent2(
  founder,
  null,
  'genesis',
  'a',
  { ...initial, owners: [genOwner] },
  { seq: 0 },
  1,
  RULES_VERSION
)
const room = genesis.id
const news = b64u(new Uint8Array(8).fill(1))
const feed = b64u(new Uint8Array(8).fill(2))
const games = b64u(new Uint8Array(8).fill(3))
const id = b64u(new Uint8Array(16).fill(1))
const fol = {
  id,
  ch: feed,
  src: room,
  sch: news,
  rn: 'Town',
  cn: 'News',
  keeper: keyId(member.ik.pk),
}
const msg = (who: Author, body: Record<string, unknown>, seq = 2) =>
  buildEvent2(who, room, 'msg', 'c', body, { seq, ap: [room], prev: [] }, 100, RULES_VERSION)
const publish = (target: string, extra: Record<string, unknown> = {}) =>
  buildEvent2(
    sender,
    room,
    'publish',
    'c',
    { ch: news, target, on: true, ...extra },
    { seq: 3, ap: [room], prev: [] },
    115,
    RULES_VERSION
  ).wire
const cert = (who: Author) => ({
  iprev: room,
  dcert: signDeviceCert2(who.ik, room, keyId(who.ik.pk), keyId(who.dk.pk), room),
})
const from = (who: Author) => {
  const post = msg(who, { ch: news, body: 'Quarterly news' })
  const od =
    who === founder ? { iprev: '', dcert: genOwner.dcert, genesis: genesis.wire } : cert(who)
  expect(validate2(post.wire, room).ok).toBe(true)
  expect(validate2(publish(post.id), room).ok).toBe(true)
  expect(validate2(genesis.wire, null).ok).toBe(true)
  return {
    post,
    fields: {
      ch: feed,
      f: id,
      body: 'Quarterly news',
      an: 'Reporter',
      o: post.wire,
      od,
      p: publish(post.id),
    },
  }
}

describe('signed followed messages', () => {
  test('a subscription retains new fields and caps the register size', () => {
    expect(validFollow({ ...fol, future: { s: true } })).toBe(true)
    expect(validFollow({ ...fol, c: 'x'.repeat(4096) })).toBe(false)
    expect(validFollow({ ...fol, keeper: 'anonymous' })).toBe(false)
    expect(validFollower({ ch: news, id, dn: 'Club' })).toBe(true)
    expect(validFollower({ ch: news, id, gone: true })).toBe(true)
    expect(validFollower({ ch: news, id, gone: 'true' })).toBe(false)
  })
  test('destination readers authenticate the founder or a subsequently certified device', () => {
    for (const writer of [founder, member]) {
      const { post, fields } = from(writer)
      expect(verifyCopy(fol, fields)?.id).toBe(post.id)
      expect(verifyCopy(fol, { ...fields, body: 'Edited in transit' })).toBeNull()
      expect(verifyCopy(fol, { ...fields, att: [] })).toBeNull()
      expect(verifyCopy(fol, { ...fields, p: publish(post.id, { on: false }) })).toBeNull()
      expect(verifyCopy(fol, { ...fields, p: publish(room) })).toBeNull()
      expect(verifyCopy({ ...fol, sch: 'different' }, fields)).toBeNull()
      expect(verifyCopy(fol, { ...fields, od: cert(sender) })).toBeNull()
    }
    const { fields } = from(founder)
    const other = buildEvent2(
      founder,
      null,
      'genesis',
      'a',
      { ...initial, owners: [genOwner], name: 'Elsewhere' },
      { seq: 0 },
      1,
      RULES_VERSION
    )
    expect(verifyCopy(fol, { ...fields, od: { ...fields.od, genesis: other.wire } })).toBeNull()
  })
  test('automatic publication carries the signed register from that source and time', () => {
    const { post, fields } = from(member)
    const automatic = (ch: string, ts: number, on = true) =>
      buildEvent2(
        founder,
        room,
        'annc',
        'a',
        { ch, on, auto: true },
        { seq: 1, ap: [room] },
        ts,
        RULES_VERSION
      ).wire
    const { p: _, ...rest } = fields
    expect(verifyCopy(fol, { ...rest, pa: automatic(news, 3) })?.publishedAt).toBe(post.wire.ev.ts)
    expect(verifyCopy(fol, { ...rest, pa: automatic(news, 101) })).toBeNull()
    expect(verifyCopy(fol, { ...rest, pa: automatic(news, 3, false) })).toBeNull()
    expect(verifyCopy(fol, { ...rest, pa: automatic(games, 3) })).toBeNull()
  })
  test('a rotated primary can certify the original device only when the identity signed its rotation', () => {
    const { fields, post } = from(member)
    const replacement = newKeyPair(),
      next = keyId(replacement.pk),
      ik = keyId(member.ik.pk),
      dk = keyId(member.dk.pk)
    const rotate = { pcert: next, keep: [dk], seen: {} }
    const ev = buildEvent2(
      member,
      room,
      'primary_rotate',
      'a',
      { ik, ...rotate, rsig: signRotation2(member.ik, room, dk, room, rotate) },
      { seq: 1, ap: [room], iprev: room },
      10,
      RULES_VERSION
    )
    const od = {
      iprev: ev.id,
      dcert: signDeviceCert2(replacement, room, ik, dk, ev.id),
      rot: [ev.wire],
    }
    expect(verifyCopy(fol, { ...fields, od })?.id).toBe(post.id)
    expect(verifyCopy(fol, { ...fields, od: { ...od, rot: [] } })).toBeNull()
    expect(verifyCopy(fol, { ...fields, od: { ...od, rot: Array(5).fill(ev.wire) } })).toBeNull()
    expect(
      verifyCopy(fol, {
        ...fields,
        od: { ...od, rot: [{ ...ev.wire, c: { ...ev.wire.c, rsig: genOwner.dcert } }] },
      })
    ).toBeNull()
  })
  test('only a valid edit by the original identity reaches the receiving channel', () => {
    const { fields, post } = from(member)
    const verified = verifyCopy(fol, fields)!
    const edit = (who: Author, target = post.id) =>
      buildEvent2(
        who,
        room,
        'edit',
        'c',
        { ch: news, target, body: 'A correction' },
        { seq: 5, ap: [room], prev: [post.id] },
        130,
        RULES_VERSION
      ).wire
    const otherDevice = { ik: member.ik, dk: newKeyPair() }
    expect(verifyFollowEdit(fol, verified, { ch: feed, f: id, e: edit(member) })?.c?.body).toBe(
      'A correction'
    )
    expect(
      verifyFollowEdit(fol, verified, {
        ch: feed,
        f: id,
        e: edit(otherDevice),
        od: cert(otherDevice),
      })?.ev.dev
    ).toBe(keyId(otherDevice.dk.pk))
    expect(verifyFollowEdit(fol, verified, { ch: feed, f: id, e: edit(otherDevice) })).toBeNull()
    expect(
      verifyFollowEdit(fol, verified, { ch: feed, f: id, e: edit(sender), od: cert(sender) })
    ).toBeNull()
    expect(verifyFollowEdit(fol, verified, { ch: feed, f: id, e: edit(member, room) })).toBeNull()
  })
})
