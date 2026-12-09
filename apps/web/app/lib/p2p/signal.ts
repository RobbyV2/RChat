import { isRecord } from '../bytes'
import { readPayload } from '../rtc_payload'
import { declaredHosts } from '../relays'
import type { RtcTarget, Signaler } from '../rtc'
import type { RtcPayload } from '../types'
import { bytesOf, hasKeys } from './canonical'
import { isCallId } from './content'
import { isKeyId } from './keys'
import { UNKNOWN, readAs, readWith, struck, type Read } from './strike'
import { guarded, lit, obj } from '../schema'

// Call signaling over the encrypted session with a contact: the media SDP and
// candidates never pass the instance, so the DTLS fingerprints they carry are authenticated by
// the session's device keys. Two message types:
// - `rtc {to, target, call, payload}`: one negotiation step of the call `call` in `target`;
// - `call {op, id, room, ...}`: ringing and the call's lifetime (calls.ts).
// Both follow the forward compatibility rule: unknown fields are ignored (and not passed on), a
// `call` op this version doesn't know is dropped without a strike, and only malformed known fields
// make a frame invalid.

export { CANDIDATE_MAX, SDP_MAX, readPayload } from '../rtc_payload'

export interface RtcFrame {
  t: 'rtc'
  to: string
  target: { p2pRoom: string }
  call: string
  payload: RtcPayload
}

export type CallOp = 'ring' | 'accept' | 'decline' | 'end' | 'busy' | 'taken'
export const CALL_OPS: readonly CallOp[] = ['ring', 'accept', 'decline', 'end', 'busy', 'taken']

export interface CallFrame {
  t: 'call'
  op: CallOp
  id: string
  room: string
  // ring: whether it is a video call.
  video?: boolean
  // ring and accept: the relay hosts this side may connect through (relays.ts).
  relays?: string[]
}

export const isRoomId = (x: unknown): x is string =>
  typeof x === 'string' && bytesOf(x, 32) !== null

// A negotiation payload as a frame field.
export const rtcPayload = guarded(
  (x: unknown): x is unknown => readPayload(x) !== null,
  'a negotiation payload'
).map(x => readPayload(x) ?? {})

const rtcFrame = obj({
  t: lit('rtc'),
  to: guarded(isKeyId, 'a key id'),
  target: obj({ p2pRoom: guarded(isRoomId, 'a room id') }),
  call: guarded(isCallId, 'a call id'),
  payload: rtcPayload,
})

export const readRtcFrame = (x: unknown): Read<RtcFrame> => readWith(rtcFrame, x, 'rtc')

// A `call` frame, `unknown` for a well-formed one whose op is newer than this version (dropped
// without a strike), or the strike of its malformed field.
export const readCallFrame = (x: unknown): Read<CallFrame> => {
  if (!isRecord(x) || !hasKeys(x, ['t', 'op', 'id', 'room'])) return struck('call')
  const { t, op, id, room, video, relays } = x
  if (t !== 'call' || typeof op !== 'string') return struck('op')
  if (!isCallId(id)) return struck('id')
  if (!isRoomId(room)) return struck('room')
  if (!CALL_OPS.includes(op as CallOp)) return op.length <= 32 ? UNKNOWN : struck('op')
  if (op === 'ring' && typeof video !== 'boolean') return struck('video')
  // Relays are read only where this version uses them.
  const withRelays = (op === 'ring' || op === 'accept') && relays !== undefined
  const hosts = withRelays ? declaredHosts(relays) : []
  if (hosts === null) return struck('relays')
  return readAs({
    t,
    op: op as CallOp,
    id,
    room,
    ...(op === 'ring' ? { video: video as boolean } : {}),
    ...(withRelays ? { relays: hosts } : {}),
  })
}

// The P2P side of rtc.ts's Signaler: each payload goes to the contact `to` (an identity key) as
// an `rtc` frame of the current call, over the session the call is bound to.
export class P2pSignaler implements Signaler {
  constructor(
    private call: () => string | null,
    private out: (to: string, frame: RtcFrame) => void
  ) {}

  send(to: string, target: RtcTarget, payload: RtcPayload) {
    const call = this.call()
    if (target.p2pRoom === undefined || call === null) return
    this.out(to, { t: 'rtc', to, target: { p2pRoom: target.p2pRoom }, call, payload })
  }
}
