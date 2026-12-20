import { answer, core } from './core_load'
import type { RtcTarget, Signaler } from '../rtc'
import type { RtcPayload } from '../types'
import { struck, type Read } from './strike'

// Call signaling over the encrypted session with a contact: the media SDP and
// candidates never pass the instance, so the DTLS fingerprints they carry are authenticated by
// the session's device keys. Two message types:
// - `rtc {to, target, call, payload}`: one negotiation step of the call `call` in `target`;
// - `call {op, id, room, ...}`: ringing and the call's lifetime (calls.ts).
// Both follow the forward compatibility rule: unknown fields are ignored (and not passed on), a
// `call` op this version doesn't know is dropped without a strike, and only malformed known fields
// make a frame invalid.

export { CANDIDATE_MAX, SDP_MAX } from '../rtc_payload'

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

type SignalKind = 'call' | 'rtc' | 'gvrtc' | 'gvoice' | 'gvkey' | 'gvrefuse' | 'gvguest'

export function readSignal<T>(kind: SignalKind, x: unknown): Read<T> {
  const result = answer<{ v: T } | { unknown: true } | { malformed: string }>(
    core().readPeerSignal(kind, JSON.stringify(x) ?? 'null')
  )
  return 'malformed' in result ? struck(result.malformed) : result
}

export const signalPart = <T>(kind: 'payload' | 'aud' | 'vid' | 'sfu', x: unknown) =>
  answer<T | null>(core().readPeerSignal(kind, JSON.stringify(x) ?? 'null'))

export const readPayload = (x: unknown) => signalPart<RtcPayload>('payload', x)
export const readRtcFrame = (x: unknown) => readSignal<RtcFrame>('rtc', x)
export const readCallFrame = (x: unknown) => readSignal<CallFrame>('call', x)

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
