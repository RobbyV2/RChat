// A hosted DM call's signed frames and keys on this device: the offer or answer it signs, the
// frames it checks, the MLS call keys its links use while the call is encrypted, and the plain
// fallback with its consent, heartbeats and return.
import {
  acked,
  emptyCall,
  expirePlain,
  hex16,
  HEARTBEAT_MS,
  livePlain,
  moveTo,
  noteOffer,
  OFFER_RING_MS,
  reduce,
  REKEY_GAP_MS,
  returnTarget,
  signCall,
  soloMove,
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
import type { CallLinks } from '../rtc'
import type { Cancel } from '../clock'

// Someone in the call switched it to plain: this device asks before it sends them anything.
export interface PlainAsk {
  user: string
  device: string
  reason: 'unsupported' | 'chosen'
  // They switched again in this call; this device consented already and acked again.
  repeat: boolean
  // This account requires encrypted calls, so it can only leave.
  refused: boolean
}

export interface DmCallView {
  dm: number
  mode: 'e2ee' | 'plain' | 'legacy'
  // How an incoming call rings, until it is answered.
  ring: OfferRing | null
  waiting: boolean
  unverified: string[]
  // The people whose plain mode keeps the call from being end-to-end encrypted.
  plainBy: string[]
  ask: PlainAsk | null
  // Where "Switch call mode" takes the call now, when it can.
  switchTo: 'plain' | 'encrypted' | null
  // The call is end-to-end encrypted again after a plain episode.
  again: boolean
}

export const CANT_JOIN = "This browser can't join encrypted calls here."
// How often a call checks its plain modes for a stopped heartbeat.
export const CHECK_MS = 5_000
// How long "end-to-end encrypted again" shows.
const AGAIN_MS = 10_000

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
  // Whether this device can seal call frames.
  supported(): boolean
  // This account refuses the plain fallback in DM calls.
  requireEncrypted(): boolean
  // How the call's links carry media now.
  links(dm: number, links: CallLinks): void
  every(ms: number, fn: () => void): Cancel
  // Since when this device's realtime connection is up; null while it is down.
  connectedSince(): number | null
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
  // The call's media runs here with the links last handed out.
  joined: boolean
  pushed: string
  pushedKeys: unknown
  beat: Cancel | null
  tick: Cancel | null
  // Plain devices this device consented to in this call.
  consented: Set<string>
  hadPlain: boolean
  againAt: number
}

const NO_VIEW = { plainBy: [], ask: null, switchTo: null, again: false }

export function dmCalls(deps: DmCallDeps) {
  let live: Live | null = null
  // Frames that came before the call they belong to was known here.
  const early: { from: string; device: string; frame: CallFrame }[] = []

  const shown = new WeakMap<Live, string>()
  const show = (l: Live | null, patch: Partial<DmCallView> = {}) => {
    if (!l) return deps.show(null)
    l.view = { ...l.view, ...patch }
    const text = JSON.stringify(l.view)
    if (shown.get(l) === text) return
    shown.set(l, text)
    deps.show(l.view)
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
    l?.beat?.()
    l?.tick?.()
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
      view: { dm, mode: 'legacy', ring: null, waiting: false, unverified: [], ...NO_VIEW },
      participants: [],
      rekeyAt: 0,
      joined: false,
      pushed: '',
      pushedKeys: null,
      beat: null,
      tick: null,
      consented: new Set(),
      hadPlain: false,
      againAt: 0,
      ...extra,
    }
    live = l
    l.tick = deps.every(CHECK_MS, () => check(l))
    l.participants = [...(await deps.devices(deps.me.username)), ...(await deps.devices(peer))]
    return l
  }

  const checked = async (l: Live, from: string, device: string, frame: CallFrame) => {
    const pub = await deps.signerOf(from, device)
    return valid(frame, pub, viewOf(l))
  }

  const moved = (l: Live, before: number) => {
    if (l.state.modeSeq > before) l.keys?.setModeSeq(l.state.modeSeq, true)
  }

  const apply = (l: Live, b: Parsed) => {
    const before = l.state.modeSeq
    l.state = reduce(l.state, b, viewOf(l))
    moved(l, before)
  }

  const userOf = (l: Live, device: string) =>
    l.participants.find(p => p.device === device)?.username ?? null
  const peerDevices = (l: Live) =>
    l.participants.filter(p => p.username === l.peer).map(p => p.device)
  const approved = (l: Live) => l.participants.some(p => p.device === deps.me.device && p.approved)

  // Sealed links unless someone is plain: a plain device's links are plain, and carry its media
  // once the other side acked; the other side sends nothing until it consented.
  const linksOf = (l: Live): CallLinks => {
    const lp = livePlain(l.state, deps.now())
    const keys = l.keys
    if (lp.has(deps.me.device)) {
      const ok = peerDevices(l).some(d => acked(l.state, deps.me.device, d))
      return { keys, plain: [l.peer], withheld: ok ? [] : [l.peer] }
    }
    const theirs = peerDevices(l).filter(d => lp.has(d))
    if (!theirs.length) return { keys, plain: [], withheld: [] }
    return theirs.every(d => acked(l.state, d, deps.me.device))
      ? { keys, plain: [l.peer], withheld: [] }
      : { keys, plain: [], withheld: [l.peer] }
  }

  const switchOf = (l: Live, lp: ReturnType<typeof livePlain>): DmCallView['switchTo'] => {
    if (l.ring !== null || l.view.mode === 'legacy' || !deps.supported()) return null
    const mine = lp.get(deps.me.device)
    if (mine) return mine.reason === 'chosen' ? 'encrypted' : null
    if ([...lp.values()].some(p => p.reason === 'unsupported')) return null
    if (lp.size || l.state.mode === 'plain') return 'encrypted'
    return l.keys && approved(l) && !deps.requireEncrypted() ? 'plain' : null
  }

  const stopBeat = (l: Live) => {
    l.beat?.()
    l.beat = null
  }

  // The view and the links after any change.
  const refresh = (l: Live) => {
    if (live !== l) return
    const now = deps.now()
    const lp = livePlain(l.state, now)
    if (!lp.has(deps.me.device)) stopBeat(l)
    const legacy = l.view.mode === 'legacy'
    const mode = legacy ? 'legacy' : lp.size || l.state.mode === 'plain' ? 'plain' : 'e2ee'
    let again = l.view.again && now - l.againAt < AGAIN_MS
    if (mode === 'plain') {
      l.hadPlain = true
      again = false
    } else if (mode === 'e2ee' && l.hadPlain) {
      l.hadPlain = false
      l.againAt = now
      again = true
    }
    const ask = l.view.ask && lp.has(l.view.ask.device) ? l.view.ask : null
    show(l, {
      mode,
      plainBy: [...new Set([...lp.keys()].map(d => userOf(l, d) ?? ''))].filter(Boolean),
      ask,
      switchTo: switchOf(l, lp),
      again,
    })
    if (!l.joined) return
    const links = linksOf(l)
    const key = JSON.stringify([!!links.keys, links.plain, links.withheld])
    if (key === l.pushed && links.keys === l.pushedKeys) return
    l.pushed = key
    l.pushedKeys = links.keys
    deps.links(l.dm, links)
  }

  const joined = (l: Live, links: CallLinks) => {
    l.joined = true
    l.pushed = JSON.stringify([!!links.keys, links.plain, links.withheld])
    l.pushedKeys = links.keys
    return links
  }

  const signAndApply = async (l: Live, kind: CallBody['kind'], extra: Record<string, unknown>) => {
    const b = await sendSigned(l, kind, extra)
    if (b && live === l) apply(l, b)
    return b
  }

  const startBeat = (l: Live) => {
    l.beat ??= deps.every(HEARTBEAT_MS, () => {
      void signAndApply(l, 'heartbeat', {}).then(() => refresh(l))
    })
  }

  const goPlain = async (l: Live, reason: 'unsupported' | 'chosen') => {
    const b = await signAndApply(l, 'plain', { reason, mode_seq: l.state.modeSeq })
    if (b) startBeat(l)
    refresh(l)
    return !!b
  }

  const ack = async (l: Live, device: string) => {
    const p = l.state.plain.get(device)
    if (!p) return
    const b = await signAndApply(l, 'ack_plain', { plain_device: device, plain_seq: p.seq })
    if (b) l.consented.add(device)
    refresh(l)
  }

  const groupFor = async (l: Live, create: boolean) => {
    const until = deps.now() + KEYS_WAIT_MS
    let at = await deps.group(l.dm, create)
    while (!at && live === l && deps.now() < until) {
      show(l, { waiting: true })
      await deps.wait(500)
      at = await deps.group(l.dm, false)
    }
    return live === l ? at : null
  }

  // The last plain mode ended: back to encrypted at the return target, signed by an approved
  // device, and moved to alone only when this device stayed connected through the timeout.
  const returnToEncrypted = async (l: Live) => {
    const to = returnTarget(l.state)
    if (soloMove(deps.connectedSince(), deps.now())) {
      const before = l.state.modeSeq
      l.state = moveTo(l.state, to)
      moved(l, before)
    }
    if (approved(l)) await signAndApply(l, 'encrypted', { mode_seq: to })
    refresh(l)
  }

  const check = (l: Live) => {
    if (live !== l) return
    const { state, ended } = expirePlain(l.state, deps.now(), () => true)
    l.state = state
    if (ended.length && !state.plain.size && l.keys) void returnToEncrypted(l)
    refresh(l)
  }

  // What this device does about a valid frame from the other side.
  const react = async (l: Live, b: Parsed) => {
    if (b.kind === 'plain' && l.state.plain.get(b.device)?.seq === b.seq && b.reason) {
      const ask: PlainAsk = {
        user: userOf(l, b.device) ?? l.peer,
        device: b.device,
        reason: b.reason,
        repeat: l.consented.has(b.device),
        refused: deps.requireEncrypted(),
      }
      show(l, { ask })
      if (ask.repeat && !ask.refused) await ack(l, b.device)
    }
    if ((b.kind === 'encrypted' || b.kind === 'rekey') && !l.keys && l.state.mode === 'e2ee') {
      if (!deps.supported()) {
        if (!l.state.plain.has(deps.me.device)) await goPlain(l, 'unsupported')
      } else {
        const gid = await groupFor(l, false)
        if (gid && live === l && !l.keys) await keysFor(l, gid)
      }
    }
    refresh(l)
  }

  return {
    // Places a call: signs the offer for the chosen mode, with the DM's group and call keys first
    // when encrypted. Answers the links' keys (null for a plain call) and sends the offer once
    // the server knows the call (`sendOffer`).
    async place(dm: number, peer: string, choice: DmCallChoice) {
      if (choice === 'encrypted' && !deps.supported()) throw new Error(CANT_JOIN)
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
        links: joined(l, { keys, plain: [], withheld: [] }),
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
        const b = await checked(fresh, from, device, { ...frame })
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
      const b = await checked(l, from, device, frame)
      if (!b || live !== l) return
      apply(l, b)
      if (b.kind === 'answer') show(l, { mode: l.state.mode })
      await react(l, b)
    },

    // Answers the ringing call: its keys (null for a plain or legacy call) and the signed answer.
    // A browser that can't seal frames answers an encrypted call plain: it signs `plain` after
    // the answer and sends nothing until the caller consents.
    async answer(
      dm: number
    ): Promise<{ links: CallLinks; sendAnswer: () => Promise<Parsed | null> }> {
      const l = live
      const none = { links: { keys: null, plain: [], withheld: [] }, sendAnswer: async () => null }
      if (!l || l.dm !== dm) return none
      const offer = l.offer
      if (!offer) {
        show(l, { ring: null, mode: 'legacy' })
        return none
      }
      let keys: CallKeys | null = null
      const unsupported = offer.mode === 'e2ee' && !deps.supported()
      if (unsupported && deps.requireEncrypted()) throw new Error(CANT_JOIN)
      if (offer.mode === 'e2ee' && !unsupported) {
        const at = await groupFor(l, false)
        if (!at) throw new Error('Waiting for encryption keys')
        keys = await keysFor(l, at)
      }
      l.ring = null
      show(l, { ring: null })
      const links = joined(
        l,
        unsupported
          ? { keys: null, plain: [l.peer], withheld: [l.peer] }
          : { keys, plain: [], withheld: [] }
      )
      return {
        links,
        sendAnswer: async () => {
          const a = await sendSigned(l, 'answer', {
            mode: offer.mode,
            dm_id: dm,
            to: l.peer,
            offer_nonce: offer.nonce,
          })
          if (a && unsupported) await goPlain(l, 'unsupported')
          refresh(l)
          return a
        },
      }
    },

    // "Switch call mode": to plain by choice, or back to encrypted (making the DM's group and
    // keys first when the call started plain).
    async switchMode() {
      const l = live
      if (!l) return false
      const to = l.view.switchTo
      if (to === 'plain') return goPlain(l, 'chosen')
      if (to !== 'encrypted') return false
      if (!l.keys) {
        const gid = await groupFor(l, true)
        if (!gid || live !== l) return false
        if (!l.keys && !(await keysFor(l, gid))) return false
      }
      const b = await signAndApply(l, 'encrypted', { mode_seq: returnTarget(l.state) })
      refresh(l)
      return !!b
    },

    // The answer to the consent prompt: continue without end-to-end encryption, or just close
    // a repeat notice.
    async consent() {
      const l = live
      const ask = l?.view.ask
      if (!l || !ask) return
      show(l, { ask: null })
      if (!ask.repeat && !ask.refused) await ack(l, ask.device)
    },

    // "Refresh call keys": new keys for everyone in the call, at most once a minute.
    async rekey() {
      const l = live
      if (!l?.keys || l.state.mode !== 'e2ee') return false
      const t = deps.now()
      if (t - l.rekeyAt < REKEY_GAP_MS) return false
      l.rekeyAt = t
      const next = l.state.modeSeq + 1
      const b = await signAndApply(l, 'rekey', { mode_seq: next })
      return !!b
    },

    // After the device slept: its own plain mode is announced again at once, then the others'
    // are checked against the clock.
    resume: async () => {
      const l = live
      if (!l) return
      if (l.beat) await signAndApply(l, 'heartbeat', {})
      check(l)
    },

    end,
    current: () => live?.view ?? null,
  }
}
