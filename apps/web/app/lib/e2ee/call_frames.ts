// Signed call frames: what each device says about a call's mode and keys, relayed by the
// server as `e2ee_call` and kept for joiners. A mode is shown only from a valid frame.
import { b64u, cat, lp, unb64u, utf8 } from './bytes'
import type { Scope } from './envelope'
import { MODE_SEQ_LIMIT } from './frame_keys'
import { SIG_LEN, verifyProfile } from './profile'
import { canonical } from '../p2p/canonical'
import { int, jsonObject, nullable, obj, opt, parseJson, str, choice } from '../schema'

export type CallKind =
  | 'start'
  | 'offer'
  | 'answer'
  | 'state'
  | 'encrypted'
  | 'rekey'
  | 'plain'
  | 'ack_plain'
  | 'heartbeat'

export interface CallBody {
  v: 1
  kind: CallKind
  call_id: string
  scope: Scope
  device: string
  ts: number
  seq: number
  [field: string]: unknown
}

export interface CallFrame {
  body: string
  sig: string
}

export const LIVE_MS = 30_000
export const OFFER_SKEW_MS = 5 * 60_000
export const OFFER_RING_MS = 60_000
export const SEEN_KEEP_MS = 24 * 3_600_000
export const REKEY_GAP_MS = 60_000
export const HEARTBEAT_MS = 15_000
export const LIVE_RECORD_MS = 2 * 60_000
// A signature as base64url text, and a body that may carry a signed frame as proof.
const SIG_TEXT_MAX = Math.ceil((SIG_LEN * 4) / 3)
const PROOF_BODY_MAX = 4096
const BODY_MAX = PROOF_BODY_MAX + SIG_TEXT_MAX + 1024

const HEX16 = str({ min: 32, max: 32 })
const BODY = obj({
  v: int(),
  kind: choice(
    'start',
    'offer',
    'answer',
    'state',
    'encrypted',
    'rekey',
    'plain',
    'ack_plain',
    'heartbeat'
  ),
  call_id: HEX16,
  scope: str({ min: 3, max: 32 }),
  device: str({ min: 1, max: 64 }),
  ts: int(),
  seq: int(),
  mode: opt(choice('e2ee', 'plain')),
  mode_seq: opt(int()),
  dm_id: opt(int()),
  to: opt(str({ max: 64 })),
  nonce: opt(HEX16),
  offer_nonce: opt(HEX16),
  exp: opt(int()),
  reason: opt(choice('unsupported', 'chosen')),
  plain_device: opt(str({ max: 64 })),
  plain_seq: opt(int()),
  proof: opt(
    nullable(obj({ body: str({ max: PROOF_BODY_MAX }), sig: str({ max: SIG_TEXT_MAX }) }))
  ),
})

// A frame travels as `{body, sig}` with the body as a JSON object; the signature covers its
// canonical form (keys sorted, no spaces), so the relay may reorder keys.
export const parseCallFrame = (x: unknown): CallFrame | null => {
  if (typeof x !== 'object' || x === null) return null
  const { body, sig } = x as Record<string, unknown>
  if (typeof body !== 'object' || body === null || typeof sig !== 'string') return null
  if (sig.length > SIG_TEXT_MAX) return null
  try {
    const text = canonical(body)
    return text.length <= BODY_MAX ? { body: text, sig } : null
  } catch {
    return null
  }
}

export const wireFrame = (f: CallFrame) => {
  const body = parseJson(f.body, jsonObject)
  return { body: body.ok ? body.value : {}, sig: f.sig }
}

export const callSigInput = (body: string) => cat(lp('rchat call v1'), utf8(body))

export const signCall = async (
  body: CallBody,
  sign: (input: Uint8Array) => Promise<Uint8Array>
): Promise<CallFrame> => {
  const text = canonical(body)
  return { body: text, sig: b64u(await sign(callSigInput(text))) }
}

export const hex16 = (
  random: (n: number) => Uint8Array = n => crypto.getRandomValues(new Uint8Array(n))
) => [...random(16)].map(b => b.toString(16).padStart(2, '0')).join('')

// What a device holds about seen offers (call ids and nonces), kept a day.
export type SeenOffers = Map<string, number>

export interface Participant {
  username: string
  device: string
  approved: boolean
}

export interface CallView {
  participants: Participant[]
  me: { username: string; device: string }
  dm?: { id: number; peer: string }
  scope: Scope
  callId: string | null
  now: number
  seenOffers: SeenOffers
  // Nonces of offers this device sent in this call.
  sent?: Set<string>
  liveRecord?: { call_id: string; dm_id: number; until: number } | null
}

export type Parsed = NonNullable<ReturnType<typeof parsed>>

const parsed = (text: string) => {
  if (text.length > BODY_MAX) return null
  const out = parseJson(text, BODY)
  return out.ok && out.value.v === 1 ? out.value : null
}

const signedBy = (f: CallFrame, pub: Uint8Array) => {
  if (f.sig.length > SIG_TEXT_MAX) return false
  const sig = unb64u(f.sig)
  return !!sig && verifyProfile(pub, callSigInput(f.body), sig)
}

const fresh = (b: Parsed, v: CallView) =>
  Math.abs(b.ts - v.now) <= OFFER_SKEW_MS &&
  !v.seenOffers.has(`c:${b.call_id}`) &&
  !!b.nonce &&
  !v.seenOffers.has(`n:${b.nonce}`)

const rejoin = (b: Parsed, v: CallView) =>
  !!v.liveRecord &&
  v.liveRecord.call_id === b.call_id &&
  v.liveRecord.dm_id === b.dm_id &&
  v.liveRecord.until > v.now

// The frame's body when every rule that needs no call state holds: the signature, the sender a
// participant's device (approved for plain and ack_plain), this call and scope, and for offers
// and answers the DM, the receiver and freshness. Null otherwise.
export const valid = (f: CallFrame, signerPub: Uint8Array | null, v: CallView): Parsed | null => {
  const b = parsed(f.body)
  if (!b || !signerPub || !signedBy(f, signerPub)) return null
  const from = v.participants.find(p => p.device === b.device)
  if (!from) return null
  if ((b.kind === 'plain' || b.kind === 'ack_plain') && !from.approved) return null
  if (b.scope !== v.scope) return null
  if (b.mode_seq !== undefined && (b.mode_seq < 0 || b.mode_seq >= MODE_SEQ_LIMIT)) return null
  if (b.kind === 'offer' || b.kind === 'answer') {
    if (!v.dm || b.dm_id !== v.dm.id || b.to !== v.me.username || !b.mode) return null
  }
  if (b.kind === 'offer') {
    if (v.callId !== null && b.call_id !== v.callId && !fresh(b, v)) return null
    if (v.callId === null && !fresh(b, v) && !rejoin(b, v)) return null
    return b
  }
  if (v.callId !== null && b.call_id !== v.callId) return null
  if (b.kind === 'answer' && (!b.offer_nonce || !v.sent?.has(b.offer_nonce))) return null
  if (b.kind === 'heartbeat' && Math.abs(b.ts - v.now) > LIVE_MS) return null
  return b
}

export const noteOffer = (
  seen: SeenOffers,
  b: { call_id: string; nonce?: string },
  now: number
) => {
  for (const [k, at] of seen) if (at < now - SEEN_KEEP_MS) seen.delete(k)
  seen.set(`c:${b.call_id}`, now)
  if (b.nonce) seen.set(`n:${b.nonce}`, now)
}

// A participant's plain mode: why, its `plain` frame's seq, and when (on the receiver's clock) its
// last live heartbeat came.
export interface PlainMode {
  reason: 'unsupported' | 'chosen'
  seq: number
  lastBeat: number
}

export interface CallState {
  callId: string | null
  modeSeq: number
  mode: 'e2ee' | 'plain'
  plain: Map<string, PlainMode>
  acks: Map<string, Set<string>>
  seqs: Map<string, number>
  rekeys: Map<string, number>
  // Mode changes that were well signed, for the return target.
  highest: number
}

export const emptyCall = (
  callId: string | null,
  modeSeq = 0,
  mode: 'e2ee' | 'plain' = 'e2ee'
): CallState => ({
  callId,
  modeSeq,
  mode,
  plain: new Map(),
  acks: new Map(),
  seqs: new Map(),
  rekeys: new Map(),
  highest: modeSeq,
})

const liveAt = (p: PlainMode, now: number) => now - p.lastBeat <= LIVE_MS

// The participants in plain mode at `now`: each signed its own `plain` and a heartbeat came
// within LIVE_MS.
export const livePlain = (s: CallState, now: number) =>
  new Map([...s.plain].filter(([, p]) => liveAt(p, now)))

const unsupportedLive = (s: CallState, now: number) =>
  [...livePlain(s, now).values()].some(p => p.reason === 'unsupported')

// Whether `by` consented to the current plain mode of `device`.
export const acked = (s: CallState, device: string, by: string) =>
  s.acks.get(device)?.has(by) ?? false

const endPlain = (s: CallState, device: string) => {
  s.plain.delete(device)
  s.acks.delete(device)
}

// The call state after a valid frame `b`. Frames out of order per device, a second rekey
// within a minute, and mode changes that don't raise mode_seq change nothing, though every
// well-signed mode change counts toward the return target.
export const reduce = (s: CallState, b: Parsed, v: CallView): CallState => {
  const last = s.seqs.get(b.device)
  if (last !== undefined && b.seq <= last) return s
  const next: CallState = {
    ...s,
    plain: new Map(s.plain),
    acks: new Map(s.acks),
    seqs: new Map(s.seqs).set(b.device, b.seq),
    rekeys: new Map(s.rekeys),
  }
  if (next.callId === null && (b.kind === 'start' || b.kind === 'offer')) next.callId = b.call_id
  if (b.call_id !== next.callId) return s
  if (
    b.mode_seq !== undefined &&
    (b.kind === 'plain' || b.kind === 'encrypted' || b.kind === 'rekey')
  )
    next.highest = Math.max(next.highest, b.mode_seq)
  switch (b.kind) {
    case 'start':
    case 'offer':
      if (b.mode) next.mode = b.mode
      return next
    case 'answer':
      return next
    case 'rekey': {
      const at = s.rekeys.get(b.device)
      if (at !== undefined && b.ts - at < REKEY_GAP_MS) return next
      next.rekeys.set(b.device, b.ts)
      if (b.mode_seq !== undefined && b.mode_seq > next.modeSeq) next.modeSeq = b.mode_seq
      return next
    }
    case 'encrypted':
      if (unsupportedLive(s, v.now)) return next
      if (b.mode_seq !== undefined && b.mode_seq > next.modeSeq) {
        next.modeSeq = b.mode_seq
        next.mode = 'e2ee'
        for (const [d, p] of s.plain) if (p.reason === 'chosen') endPlain(next, d)
      }
      return next
    case 'plain':
      if (!b.reason) return next
      endPlain(next, b.device)
      next.plain.set(b.device, {
        reason: b.reason,
        seq: b.seq,
        lastBeat: Math.abs(b.ts - v.now) <= LIVE_MS ? v.now : -Infinity,
      })
      next.mode = 'plain'
      return next
    case 'heartbeat': {
      const p = next.plain.get(b.device)
      if (p) next.plain.set(b.device, { ...p, lastBeat: v.now })
      return next
    }
    case 'ack_plain': {
      const p = b.plain_device ? next.plain.get(b.plain_device) : undefined
      if (b.plain_device && p && p.seq === b.plain_seq)
        next.acks.set(b.plain_device, new Set([...(next.acks.get(b.plain_device) ?? []), b.device]))
      return next
    }
    case 'state':
      return next
  }
}

// Ends the plain modes at `now` whose heartbeat stopped or whose device left the call.
export const expirePlain = (
  s: CallState,
  now: number,
  present: (device: string) => boolean
): { state: CallState; ended: string[] } => {
  const ended = [...s.plain].filter(([d, p]) => !liveAt(p, now) || !present(d)).map(([d]) => d)
  if (!ended.length) return { state: s, ended }
  const state = { ...s, plain: new Map(s.plain), acks: new Map(s.acks) }
  for (const d of ended) endPlain(state, d)
  return { state, ended }
}

// The mode_seq a call returns to encrypted at once its last plain mode ended: one above every
// well-signed mode change, never below the current one. Every client gets the same value from
// the same frames.
export const returnTarget = (s: CallState) => Math.max(s.highest + 1, s.modeSeq)

// Whether a client may move to the return target on its own at a heartbeat timeout: only when
// its socket stayed connected for the whole timeout.
export const soloMove = (connectedSince: number | null, now: number) =>
  connectedSince !== null && now - connectedSince >= LIVE_MS

// The state after this client moved to `to` itself.
export const moveTo = (s: CallState, to: number): CallState =>
  to > s.modeSeq ? { ...s, modeSeq: to, mode: 'e2ee', highest: Math.max(s.highest, to) } : s

// A joiner's state from the kept frames, walked in order, then members' state frames, which
// raise it only through the signed frame each carries as its proof.
export const joinFrom = (
  kept: { frame: CallFrame; pub: Uint8Array | null }[],
  states: { frame: CallFrame; pub: Uint8Array | null; proofPub: Uint8Array | null }[],
  v: CallView
): CallState => {
  let s = emptyCall(v.callId)
  for (const k of kept) {
    const b = valid(k.frame, k.pub, { ...v, callId: s.callId })
    if (b) s = reduce(s, b, v)
  }
  for (const st of states) {
    const b = valid(st.frame, st.pub, { ...v, callId: s.callId })
    if (!b || b.kind !== 'state' || !b.proof) continue
    const p = valid(b.proof, st.proofPub, { ...v, callId: s.callId })
    if (p && (p.kind === 'encrypted' || p.kind === 'rekey') && (p.mode_seq ?? 0) > s.modeSeq)
      s = reduce(s, p, v)
  }
  return s
}
