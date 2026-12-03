// A hosted DM call's signed frames and keys on this device: the offer or answer it signs, the
// frames it checks, and the MLS call keys its links use while the call is encrypted.
import {
  emptyCall,
  hex16,
  noteOffer,
  OFFER_RING_MS,
  reduce,
  REKEY_GAP_MS,
  signCall,
  valid,
  type CallBody,
  type CallFrame,
  type CallState,
  type CallView,
  type Parsed,
  type Participant,
  type SeenOffers,
} from './call_frames'
import { onOffer, type DmCallChoice, type OfferRing } from './call_mode'
import {
  callLock,
  mlsCallKeys,
  CALL_OPEN_ELSEWHERE,
  type CallKeys,
  type CallMls,
} from './frame_keys'
import type { Scope } from './envelope'

export interface DmCallView {
  dm: number
  mode: 'e2ee' | 'plain' | 'legacy'
  // How an incoming call rings, until it is answered.
  ring: OfferRing | null
  waiting: boolean
  unverified: string[]
}

export interface DmCallDeps {
  me: { username: string; device: string }
  mls: CallMls & { sign(input: Uint8Array): Promise<Uint8Array> }
  // The devices of an account that may take part, and whether each is approved.
  devices(username: string): Promise<Participant[]>
  signerOf(username: string, device: string): Promise<Uint8Array | null>
  send(scope: Scope, frame: CallFrame): boolean
  // The DM's group, made first when `create`; null while it isn't live here.
  group(dm: number, create: boolean): Promise<string | null>
  onEpoch(cb: (gid: string) => void): () => void
  ever(dm: number): boolean
  now(): number
  wait(ms: number): Promise<void>
  show(v: DmCallView | null): void
  seen: SeenOffers
}

const KEYS_WAIT_MS = 20_000

interface Live {
  dm: number
  peer: string
  scope: Scope
  callId: string
  state: CallState
  seq: number
  sent: Set<string>
  offer: Parsed | null
  ring: OfferRing | null
  keys: CallKeys | null
  lock: { release(): void } | null
  view: DmCallView
  participants: Participant[]
  rekeyAt: number
}

export function dmCalls(deps: DmCallDeps) {
  let live: Live | null = null
  // Frames that came before the call they belong to was known here.
  const early: { from: string; device: string; frame: CallFrame }[] = []

  const show = (l: Live | null, patch: Partial<DmCallView> = {}) => {
    if (l) l.view = { ...l.view, ...patch }
    deps.show(l ? l.view : null)
  }

  const viewOf = (l: Live): CallView => ({
    participants: l.participants,
    me: deps.me,
    dm: { id: l.dm, peer: l.peer },
    scope: l.scope,
    callId: l.callId || null,
    now: deps.now(),
    seenOffers: deps.seen,
    sent: l.sent,
    liveRecord: null,
  })

  const body = (l: Live, kind: CallBody['kind'], extra: Record<string, unknown>): CallBody => ({
    v: 1,
    kind,
    call_id: l.callId,
    scope: l.scope,
    device: deps.me.device,
    ts: deps.now(),
    seq: l.seq++,
    ...extra,
  })

  const sendSigned = async (l: Live, kind: CallBody['kind'], extra: Record<string, unknown>) => {
    const b = body(l, kind, extra)
    const frame = await signCall(b, deps.mls.sign)
    if (live !== l || !deps.send(l.scope, frame)) return null
    return b as unknown as Parsed
  }

  const keysFor = async (l: Live, gid: string) => {
    const lock = await callLock(deps.me.device)
    if (!lock) throw new Error(CALL_OPEN_ELSEWHERE)
    l.lock = lock
    const unverified = new Set<string>()
    const keys = mlsCallKeys(
      { scope: l.scope, group: gid, callId: l.callId, modeSeq: l.state.modeSeq },
      {
        mls: deps.mls,
        onEpoch: deps.onEpoch,
        onUnverified: () => {
          if (live !== l || unverified.has(l.peer)) return
          unverified.add(l.peer)
          show(l, { unverified: [...unverified] })
        },
      }
    )
    l.keys = keys
    show(l, { waiting: true })
    const until = deps.now() + KEYS_WAIT_MS
    while (!(await keys.ready())) {
      if (live !== l) return null
      if (deps.now() > until) throw new Error('Waiting for encryption keys')
      await deps.wait(500)
    }
    if (live !== l) return null
    show(l, { waiting: false })
    return keys
  }

  const end = () => {
    const l = live
    live = null
    early.length = 0
    l?.keys?.dispose()
    l?.lock?.release()
    deps.show(null)
  }

  const start = async (dm: number, peer: string, extra: Partial<Live> = {}): Promise<Live> => {
    end()
    const l: Live = {
      dm,
      peer,
      scope: `d:${dm}`,
      callId: hex16(),
      state: emptyCall(null),
      seq: 0,
      sent: new Set(),
      offer: null,
      ring: null,
      keys: null,
      lock: null,
      view: { dm, mode: 'legacy', ring: null, waiting: false, unverified: [] },
      participants: [],
      rekeyAt: 0,
      ...extra,
    }
    live = l
    l.participants = [...(await deps.devices(deps.me.username)), ...(await deps.devices(peer))]
    return l
  }

  const check = async (l: Live, from: string, device: string, frame: CallFrame) => {
    const pub = await deps.signerOf(from, device)
    return valid(frame, pub, viewOf(l))
  }

  const apply = (l: Live, b: Parsed) => {
    const before = l.state.modeSeq
    l.state = reduce(l.state, b, viewOf(l))
    if (l.state.modeSeq > before) l.keys?.setModeSeq(l.state.modeSeq, true)
  }

  return {
    // Places a call: signs the offer for the chosen mode, with the DM's group and call keys first
    // when encrypted. Answers the links' keys (null for a plain call) and sends the offer once
    // the server knows the call (`sendOffer`).
    async place(dm: number, peer: string, choice: DmCallChoice) {
      const l = await start(dm, peer)
      l.state = emptyCall(l.callId, 0, choice === 'encrypted' ? 'e2ee' : 'plain')
      show(l, { mode: l.state.mode })
      let keys: CallKeys | null = null
      if (choice === 'encrypted') {
        const gid = await deps.group(dm, true)
        if (!gid) {
          end()
          throw new Error("Can't start an encrypted call right now. Try again.")
        }
        keys = await keysFor(l, gid)
      }
      const nonce = hex16()
      l.sent.add(nonce)
      return {
        keys,
        sendOffer: () =>
          sendSigned(l, 'offer', {
            mode: l.state.mode,
            dm_id: dm,
            to: peer,
            nonce,
            exp: deps.now() + OFFER_RING_MS,
          }),
      }
    },

    // A frame relayed for DM `dm` by `from`'s device `device`.
    async receive(dm: number, peer: string, from: string, device: string, frame: CallFrame) {
      const l = live
      if (!l || l.dm !== dm) {
        if (from === deps.me.username) return
        const fresh = await start(dm, peer, { callId: '' })
        if (live !== fresh) return
        const b = await check(fresh, from, device, { ...frame })
        const view = viewOf(fresh)
        const offer = b && b.kind === 'offer' ? b : null
        if (!offer) {
          early.push({ from, device, frame })
          const ring = onOffer(null, true, {
            hasGroup: !!(await deps.group(dm, false)),
            ever: deps.ever(dm),
          })
          fresh.ring = ring
          show(fresh, { ring, mode: 'legacy' })
          return
        }
        noteOffer(deps.seen, offer, view.now)
        fresh.callId = offer.call_id
        fresh.offer = offer
        fresh.state = reduce(emptyCall(null), offer, view)
        fresh.ring = onOffer(offer, true, { hasGroup: false, ever: false })
        show(fresh, { ring: fresh.ring, mode: fresh.state.mode })
        return
      }
      const b = await check(l, from, device, frame)
      if (!b || live !== l) return
      apply(l, b)
      if (b.kind === 'answer') show(l, { mode: l.state.mode })
    },

    // Answers the ringing call: its keys (null for a plain or legacy call) and the signed answer.
    async answer(
      dm: number
    ): Promise<{ keys: CallKeys | null; sendAnswer: () => Promise<Parsed | null> }> {
      const l = live
      const none = { keys: null, sendAnswer: async () => null }
      if (!l || l.dm !== dm) return none
      const offer = l.offer
      if (!offer) {
        show(l, { ring: null, mode: 'legacy' })
        return none
      }
      let keys: CallKeys | null = null
      if (offer.mode === 'e2ee') {
        const gid = await deps.group(dm, false)
        const until = deps.now() + KEYS_WAIT_MS
        let at = gid
        while (!at && live === l && deps.now() < until) {
          show(l, { waiting: true })
          await deps.wait(500)
          at = await deps.group(dm, false)
        }
        if (!at) throw new Error('Waiting for encryption keys')
        keys = await keysFor(l, at)
      }
      show(l, { ring: null })
      return {
        keys,
        sendAnswer: () =>
          sendSigned(l, 'answer', {
            mode: offer.mode,
            dm_id: dm,
            to: l.peer,
            offer_nonce: offer.nonce,
          }),
      }
    },

    // "Refresh call keys": new keys for everyone in the call, at most once a minute.
    async rekey() {
      const l = live
      if (!l?.keys || l.state.mode !== 'e2ee') return false
      const t = deps.now()
      if (t - l.rekeyAt < REKEY_GAP_MS) return false
      l.rekeyAt = t
      const next = l.state.modeSeq + 1
      const b = await sendSigned(l, 'rekey', { mode_seq: next })
      if (b) apply(l, b)
      return !!b
    },

    end,
    current: () => live?.view ?? null,
  }
}
