import { describe, expect, test } from 'bun:test'
import { prng } from './p2p_net'
import { b64u } from '../p2p/canonical'
import { CAPS_MAX, readCaps } from '../p2p/frames'
import { keyId, newKeyPair } from '../p2p/keys'
import type { Session } from '../p2p/session'
import { readCallFrame, readRtcFrame } from '../p2p/signal'
import {
  badSignature,
  malformed,
  readWith,
  Strike,
  unentitled,
  volume,
  type Read,
} from '../p2p/strike'
import { int, obj, str, tagged } from '../schema'
import { readVoiceFrame, readVoiceRefuse, readVoiceRtc } from '../p2p/voice'
import { validate2 } from '../p2p/event_v2'
import { newerEvent, refusedFor } from '../p2p/refused'

const ik = keyId(newKeyPair().pk)
const dk = keyId(newKeyPair().pk)
const room = b64u(new Uint8Array(32).fill(3))
const id = b64u(new Uint8Array(16).fill(5))
const sig = b64u(new Uint8Array(64).fill(1))
const CH = b64u(new Uint8Array(8).fill(9))

const call = { t: 'call', op: 'end', id, room }
const rtc = { t: 'rtc', to: ik, target: { p2pRoom: room }, call: id, payload: { muted: true } }
const voice = { t: 'gvoice', room, ch: CH, on: true, n: 5, dk, sig }
const refuse = { t: 'gvrefuse', room, ch: CH, relays: ['turn.example.com'] }
const vrtc = { t: 'gvrtc', to: ik, target: { p2pRoom: room, ch: CH }, payload: { muted: true } }

const kind = (r: Read<unknown>) => ('v' in r ? 'frame' : 'unknown' in r ? 'unknown' : 'strike')

describe('what earns a strike', () => {
  test('a strike has one of four reasons, and nothing else makes one', () => {
    const reasons = [malformed('n'), badSignature('voice'), volume('push'), unentitled('rtc')]
    expect(reasons.map(r => [r.kind, r.what])).toEqual([
      ['malformed', 'n'],
      ['signature', 'voice'],
      ['volume', 'push'],
      ['unentitled', 'rtc'],
    ])
    const forged = Strike as unknown as new (key: symbol, kind: string, what: string) => Strike
    expect(() => new forged(Symbol('strike'), 'malformed', 'x')).toThrow()
    const strikes = (s: Session) => {
      // @ts-expect-error a strike needs its reason
      s.strike()
      // @ts-expect-error a count is not a reason
      s.strike(2)
      s.strike(malformed('n'))
    }
    expect(typeof strikes).toBe('function')
  })

  test('a field this version does not know costs nothing in any frame', () => {
    const more = { later: { x: 1 }, flag: true }
    expect(kind(readCallFrame({ ...call, ...more }))).toBe('frame')
    expect(kind(readRtcFrame({ ...rtc, ...more, payload: { muted: true, hold: 1 } }))).toBe('frame')
    expect(kind(readVoiceFrame({ ...voice, ...more }))).toBe('frame')
    expect(kind(readVoiceRefuse({ ...refuse, ...more }))).toBe('frame')
    expect(kind(readVoiceRtc({ ...vrtc, ...more, target: { ...vrtc.target, dm: 3 } }))).toBe(
      'frame'
    )
  })

  test('unrecognized fields, operations and message kinds never strike a peer', () => {
    const random = prng(739812)
    const nextName = () => 'x' + Math.floor(random() * 0x100000000).toString(36)
    const frame = tagged('t', { call: obj({ op: str() }) })
    for (let i = 0; i < 512; i++) {
      const extra = Object.fromEntries(
        Array.from({ length: 1 + Math.floor(random() * 6) }, () => [
          nextName(),
          [null, false, nextName(), random(), [nextName()], { [nextName()]: i }][
            Math.floor(random() * 6)
          ],
        ])
      )
      expect(kind(readCallFrame({ ...call, ...extra }))).toBe('frame')
      expect(kind(readRtcFrame({ ...rtc, ...extra, payload: { ...rtc.payload, ...extra } }))).toBe(
        'frame'
      )
      expect(kind(readVoiceFrame({ ...voice, ...extra }))).toBe('frame')
      expect(kind(readCallFrame({ ...call, ...extra, op: nextName() }))).toBe('unknown')
      expect(kind(readWith(frame, { ...extra, t: nextName() }, 'call'))).toBe('unknown')
    }
  })

  test('a media source, capability or repeated relay a newer peer sends costs nothing', () => {
    const captures = { camera: null, screen: 'ab'.repeat(8) }
    const newer = { ...captures, window: 'cd'.repeat(8) }
    const read = readRtcFrame({ ...rtc, payload: { sources: newer, watch: newer } })
    expect('v' in read && read.v.payload.sources).toEqual(captures)
    expect('v' in read && read.v.payload.watch).toEqual(captures)
    const many = Array.from({ length: CAPS_MAX + 4 }, (_, n) => `c${n}`)
    expect(readCaps(many)).toEqual(many.slice(0, CAPS_MAX))
    expect(readCaps(undefined)).toEqual([])
    expect(readCaps(['hd', 5])).toBeNull()
    expect(readCaps('hd')).toBeNull()
    const twice = ['turn.example.com', 'TURN.example.com']
    expect(kind(readCallFrame({ ...call, op: 'ring', video: false, relays: twice }))).toBe('frame')
    expect(kind(readVoiceFrame({ ...voice, relays: twice }))).toBe('frame')
    expect(kind(readVoiceRefuse({ ...refuse, relays: twice }))).toBe('frame')
  })

  test('an op this version does not know is unknown, not a strike', () => {
    expect(readCallFrame({ ...call, op: 'hold', until: 5 })).toEqual({ unknown: true })
    expect(kind(readCallFrame({ ...call, op: 'x'.repeat(33) }))).toBe('strike')
  })

  test('a malformed audio note leaves the voice frame standing without it', () => {
    const read = readVoiceFrame({ ...voice, aud: { sig: 'short', m: true } })
    expect('v' in read && read.v.aud).toBeUndefined()
  })

  test('a malformed known field earns a strike that names it', () => {
    const named = (r: Read<unknown>) => ('strike' in r ? `${r.strike.kind} ${r.strike.what}` : null)
    expect(named(readCallFrame({ ...call, id: 'short' }))).toBe('malformed id')
    expect(named(readCallFrame({ ...call, op: 'ring' }))).toBe('malformed video')
    expect(named(readCallFrame({ ...call, room: 5 }))).toBe('malformed room')
    expect(named(readCallFrame(null))).toBe('malformed call')
    expect(named(readRtcFrame({ ...rtc, to: 'bob' }))).toBe('malformed to')
    expect(named(readRtcFrame({ ...rtc, payload: { muted: 'yes' } }))).toBe('malformed payload')
    for (const fk of [{ id: 2 ** 30, k: 'A'.repeat(43) }, { id: 1, k: 'A'.repeat(42) }, 'k'])
      expect(named(readRtcFrame({ ...rtc, payload: { fk } }))).toBe('malformed payload')
    expect(named(readVoiceFrame({ ...voice, n: -1 }))).toBe('malformed n')
    expect(named(readVoiceFrame({ ...voice, on: 'yes' }))).toBe('malformed on')
    expect(named(readVoiceFrame({ ...voice, sig: 'short' }))).toBe('malformed sig')
    expect(named(readVoiceRefuse({ ...refuse, relays: 'x' }))).toBe('malformed relays')
    expect(named(readVoiceRtc({ ...vrtc, target: { p2pRoom: room } }))).toBe('malformed target')
  })
})

describe('events of a newer version', () => {
  test('a newer format or layer is dropped at no cost; refusals of a sender are unentitled', () => {
    expect(newerEvent({ v: 3, t: 'msg' })).toBe(true)
    expect(newerEvent({ v: 2, L: 'z' })).toBe(true)
    for (const known of [
      { v: 2, L: 'a' },
      { v: 2, L: 'c' },
      { v: 1 },
      { v: '3' },
      { v: 2.5 },
      null,
    ])
      expect([known, newerEvent(known)]).toEqual([known, false])
    expect(validate2({ ev: { v: 3 }, c: null, sig }, room)).toEqual({ ok: false, why: 'newer' })
    expect(validate2({ ev: { v: 2, L: 'q' }, c: null, sig }, room)).toEqual({
      ok: false,
      why: 'newer',
    })
    expect(validate2({ ev: { v: 2, L: 'a' }, c: null, sig }, room)).toEqual({
      ok: false,
      why: 'shape',
    })
    expect(refusedFor('newer', id)).toEqual({ ok: false, later: false, id, newer: true })
    for (const why of ['room', 'sender', 'device', 'revoked', 'server'])
      expect(refusedFor(why, id).unentitled).toBe(true)
    for (const why of ['shape', 'signature', 'content'])
      expect(refusedFor(why, id).unentitled).toBe(false)
  })
})

describe('frames read through their schema', () => {
  test('a newer kind costs nothing, and a malformed field strikes under its own name', () => {
    const frame = tagged('op', { start: obj({ n: int(), room: str() }) })
    const named = (r: Read<unknown>) =>
      'strike' in r ? `${r.strike.kind} ${r.strike.what}` : 'unknown' in r ? 'unknown' : 'frame'
    expect(named(readWith(frame, { op: 'start', n: 1, room: 'r', extra: true }, 'x'))).toBe('frame')
    expect(named(readWith(frame, { op: 'later', anything: 1 }, 'x'))).toBe('unknown')
    expect(named(readWith(frame, { op: 'start', n: 'one', room: 'r' }, 'x'))).toBe('malformed n')
    expect(named(readWith(frame, 'not a frame', 'x'))).toBe('malformed x')
    expect(named(readVoiceRefuse({ ...refuse, ch: 7 }))).toBe('malformed ch')
  })
})
