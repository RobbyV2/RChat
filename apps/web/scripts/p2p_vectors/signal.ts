// Call signaling frames of p2p/signal.ts: what each frame reads as, a strike or nothing.
import { b64u } from '../../app/lib/p2p/canonical'
import {
  CALL_OPS,
  CANDIDATE_MAX,
  readCallFrame,
  readPayload,
  readRtcFrame,
  SDP_MAX,
} from '../../app/lib/p2p/signal'
import type { Read } from '../../app/lib/p2p/strike'
import { bytesOfName, digestOf, id } from './fixed'

// Rust maps enumerate fields alphabetically. Keep the original fixture's
// field order when printing parsed signals, including every returned field.
const fields = [
  't',
  'to',
  'target',
  'call',
  'payload',
  'id',
  'room',
  'video',
  'relays',
  'op',
  'description',
  'candidate',
  'type',
  'sdp',
  'sdpMid',
  'sdpMLineIndex',
  'usernameFragment',
  'muted',
  'cam',
  'screen',
  'restart',
  'sid',
  'rsid',
  'sources',
  'watch',
  'preview',
  'fk',
  'k',
]
const printed = (value: unknown): unknown => {
  if (!value || typeof value !== 'object') return value
  if (Array.isArray(value)) return value.map(printed)
  return Object.fromEntries(
    Object.entries(value)
      .sort(([a], [b]) => fields.indexOf(a) - fields.indexOf(b))
      .map(([k, v]) => [k, printed(v)])
  )
}

export const readOut = <T>(r: Read<T>) =>
  'v' in r
    ? { v: r.v }
    : 'strike' in r
      ? { strike: { kind: r.strike.kind, what: r.strike.what } }
      : { unknown: true }

export const signalVectors = () => {
  const room = digestOf('room dm')
  const call = b64u(bytesOfName('call', 16))
  const to = id('ik bob')
  const rtc = (payload: unknown, more: Record<string, unknown> = {}) => ({
    t: 'rtc',
    to,
    target: { p2pRoom: room },
    call,
    payload,
    ...more,
  })
  const ring = (more: Record<string, unknown> = {}) => ({
    t: 'call',
    op: 'ring',
    id: call,
    room,
    video: true,
    ...more,
  })
  const offer = { description: { type: 'offer', sdp: 'v=0\r\n' } }
  const candidate = {
    candidate: {
      candidate: 'candidate:1 1 udp 1 192.0.2.1 9 typ host',
      sdpMid: '0',
      sdpMLineIndex: 0,
      usernameFragment: 'abcd',
    },
  }
  const payloads: [string, unknown][] = [
    ['an offer', offer],
    ['an answer without sdp', { description: { type: 'answer' } }],
    ['a description with an unknown field', { description: { type: 'offer', sdp: 'x', later: 1 } }],
    ['a description of an unknown type', { description: { type: 'counter', sdp: 'x' } }],
    ['sdp at its limit', { description: { type: 'offer', sdp: 'x'.repeat(SDP_MAX) } }],
    ['sdp past its limit', { description: { type: 'offer', sdp: 'x'.repeat(SDP_MAX + 1) } }],
    ['a candidate', candidate],
    [
      'a candidate with nulls',
      { candidate: { candidate: '', sdpMid: null, sdpMLineIndex: null, usernameFragment: null } },
    ],
    ['a candidate past its limit', { candidate: { candidate: 'c'.repeat(CANDIDATE_MAX + 1) } }],
    ['a candidate line index of 64', { candidate: { candidate: 'c', sdpMLineIndex: 64 } }],
    ['a candidate with an unknown field', { candidate: { candidate: 'c', foundation: 'x' } }],
    ['flags', { muted: true, cam: false, screen: true, restart: false }],
    ['a flag that is no boolean', { muted: 1 }],
    ['session ids', { sid: 'abc123', rsid: '0'.repeat(32) }],
    ['a session id in upper case', { sid: 'ABC' }],
    ['a session id of 33 characters', { sid: '0'.repeat(33) }],
    ['a frame key', { fk: { id: 3, k: b64u(bytesOfName('frame key', 32)) } }],
    [
      'a frame key with an unknown field',
      { fk: { id: 3, k: b64u(bytesOfName('frame key', 32)), alg: 'x' } },
    ],
    ['a frame key of 31 bytes', { fk: { id: 3, k: b64u(bytesOfName('frame key', 31)) } }],
    ['a frame key with a negative id', { fk: { id: -1, k: b64u(bytesOfName('frame key', 32)) } }],
    ['a field this version does not know', { ...offer, later: { x: 1 } }],
    ['empty', {}],
    ['not an object', 'offer'],
    ['null', null],
    ['an array', []],
  ]
  const rtcFrames: [string, unknown][] = [
    ['an offer', rtc(offer)],
    ['a candidate', rtc(candidate)],
    ['a field this version does not know', rtc(offer, { later: 1 })],
    [
      'a field this version does not know in the target',
      { ...rtc(offer), target: { p2pRoom: room, hosted: 1 } },
    ],
    ['a payload field this version does not know', rtc({ ...offer, later: 1 })],
    ['a recipient that is no key', rtc(offer, { to: 'bob' })],
    ['a room that is no id', { ...rtc(offer), target: { p2pRoom: 'x' } }],
    ['a target without a room', { ...rtc(offer), target: {} }],
    ['a call id of the wrong length', rtc(offer, { call: room })],
    ['a malformed payload', rtc({ description: { type: 'offer', sdp: 7 } })],
    ['without a payload', (({ payload: _p, ...rest }) => rest)(rtc(offer))],
    ['another type', rtc(offer, { t: 'rtc2' })],
    ['not an object', 'rtc'],
  ]
  const callFrames: [string, unknown][] = [
    ...CALL_OPS.map((op): [string, unknown] => [
      `${op}`,
      { t: 'call', op, id: call, room, ...(op === 'ring' ? { video: false } : {}) },
    ]),
    ['a ring with relays', ring({ relays: ['turn.example.org', 'relay.example.net'] })],
    [
      'an accept with relays',
      { t: 'call', op: 'accept', id: call, room, relays: ['turn.example.org'] },
    ],
    ['a ring with relays that are null', ring({ relays: null })],
    ['a ring with a relay that is no host', ring({ relays: ['not a host'] })],
    ['a ring with relays that are no list', ring({ relays: 'turn.example.org' })],
    ['a ring without video', (({ video: _v, ...rest }) => rest)(ring())],
    ['a ring with video as a number', ring({ video: 1 })],
    [
      'a decline with relays that would be malformed in a ring',
      { t: 'call', op: 'decline', id: call, room, relays: 7 },
    ],
    ['an op this version does not know', { t: 'call', op: 'hold', id: call, room }],
    [
      'an op this version does not know with a malformed id',
      { t: 'call', op: 'hold', id: 'x', room },
    ],
    ['an op that is no text', { t: 'call', op: 7, id: call, room }],
    ['an op of 33 characters', { t: 'call', op: 'x'.repeat(33), id: call, room }],
    ['without an op', { t: 'call', id: call, room }],
    ['a field this version does not know', ring({ later: [1] })],
    ['a call id that is no id', ring({ id: 'x' })],
    ['a room that is no id', ring({ room: 5 })],
    ['not an object', ['call']],
  ]
  return {
    v: 1,
    ops: CALL_OPS,
    sdp_max: SDP_MAX,
    candidate_max: CANDIDATE_MAX,
    // The payload read (unknown fields dropped), or null.
    payloads: payloads.map(([name, x]) => ({
      name,
      x: JSON.stringify(x ?? null).length <= 2000 ? x : null,
      big: JSON.stringify(x ?? null).length > 2000 ? JSON.stringify(x).length : null,
      read: (() => {
        const r = readPayload(x)
        return r && JSON.stringify(r).length > 2000 ? 'taken' : printed(r)
      })(),
    })),
    rtc: rtcFrames.map(([name, x]) => ({ name, x, read: printed(readOut(readRtcFrame(x))) })),
    call: callFrames.map(([name, x]) => ({ name, x, read: printed(readOut(readCallFrame(x))) })),
  }
}
