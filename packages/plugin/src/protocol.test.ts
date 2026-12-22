import { expect, test } from 'bun:test'
import { decodeEnvelope, encodeEnvelope, ProtocolError } from './protocol'

test('envelopes preserve JSON and binary parts', () => {
  const encoded = encodeEnvelope({
    op: 'api.call',
    id: 7,
    body: { path: '/api/ping', ok: true },
    parts: [new Uint8Array([1, 2, 3])],
  })
  expect(decodeEnvelope(encoded)).toEqual({
    op: 'api.call',
    id: 7,
    body: { path: '/api/ping', ok: true },
    parts: [new Uint8Array([1, 2, 3])],
  })
})

test('envelopes reject malformed operations and trailing bytes', () => {
  expect(() => encodeEnvelope({ op: 'Bad op', id: 1, body: null, parts: [] })).toThrow(
    ProtocolError
  )
  const encoded = encodeEnvelope({ op: 'event', id: 1, body: null, parts: [] })
  expect(() => decodeEnvelope(new Uint8Array([...encoded, 0]))).toThrow(ProtocolError)
})
