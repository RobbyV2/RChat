import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { PeerFrameSchema, RecipientField } from '../fed/gen/rchat/p2p/v1/peer_pb'
import { b64u, fromB64u, utf8 } from '../p2p/canonical'
import { decodeApplication, encodeMessage, MESSAGE_MAX, type Message } from '../p2p/frames'
import { decodePeer, encodePeer } from '../p2p/protobuf'

const vectors = JSON.parse(
  readFileSync(
    new URL('../../../../../crates/p2p-proto/tests/peer_frames.json', import.meta.url),
    'utf8'
  )
) as { msg: Message; wire: string }[]

test('every peer case matches the shared Rust wire vectors without a JSON fallback', () => {
  expect(vectors.map(v => v.msg.t)).toEqual(PeerFrameSchema.fields.map(f => f.name))
  for (const { msg, wire } of vectors) {
    const bytes = fromB64u(wire)
    expect(encodePeer(msg)).toEqual(bytes)
    expect(encodeMessage(msg, true)).toEqual(bytes)
    expect(decodeApplication(bytes, true)).toEqual(msg)
    expect(() => decodeApplication(bytes, false)).toThrow()
    expect(decodeApplication(encodeMessage(msg, false), false)).toEqual(msg)
  }
})

test('the original objects, snapshot bytes, blind prefix and paging fields cross intact', () => {
  // Includes a future field which must not be parsed and serialized again.
  const object = new Uint8Array(120_000).fill(0xff)
  object.set([0xf8, 0x07, 0x01])
  const snapshot = new Uint8Array([0xff, 0x00, 0xf0, 0x80])
  const msg = {
    t: 'letter_push',
    bundle: {
      id: b64u(new Uint8Array(32)),
      to: 'abcdefghijklmnopqrstuv',
      via: 'bcc',
      start: 0,
      objects: [b64u(object)],
      more: false,
      snapshots: [b64u(snapshot)],
      snapshotStart: 0,
      snapshotMore: false,
      carrier: 'carrier',
    },
  }
  const wire = encodeMessage(msg, true)
  expect(wire.length).toBeLessThan(encodeMessage(msg, false).length * 0.8)
  const { body } = fromBinary(PeerFrameSchema, wire)
  if (body.case !== 'letterPush' || !body.value.bundle) throw new Error('missing letter')
  const b = body.value.bundle
  expect(b.via).toBe(RecipientField.BCC)
  expect(b.objects[0]).toEqual(object)
  expect(b.snapshots?.values[0]).toEqual(snapshot)
  expect(decodePeer(wire)).toEqual(msg)
  b.via = RecipientField.UNSPECIFIED
  expect(() => decodePeer(toBinary(PeerFrameSchema, create(PeerFrameSchema, { body })))).toThrow()
})

test('malformed protobuf fails, unknown cases are skipped and caps cannot bypass limits', () => {
  expect(decodeApplication(Uint8Array.of(0x82, 0x08, 0), true)).toBeNull()
  for (const bytes of [
    new Uint8Array(),
    new Uint8Array(MESSAGE_MAX + 1),
    Uint8Array.of(10, 1),
    Uint8Array.of(10, 0, 18, 0),
    toBinary(
      PeerFrameSchema,
      create(PeerFrameSchema, { body: { case: 'blobHas', value: { rid: 2n ** 53n } } })
    ),
    toBinary(
      PeerFrameSchema,
      create(PeerFrameSchema, {
        body: { case: 'sheads', value: { heads: { values: Array(8193).fill(new Uint8Array()) } } },
      })
    ),
    toBinary(
      PeerFrameSchema,
      create(PeerFrameSchema, {
        body: { case: 'push', value: { event: { core: { preimage: utf8('{"x": 1}') } } } },
      })
    ),
  ])
    expect(() => decodeApplication(bytes, true)).toThrow()
})
