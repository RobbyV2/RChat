import { LAYERS_MAX, Receivers, subscriptions, type Subscription } from './subscriptions'
import { frameConfig, protectReceiver, protectSender } from './e2ee'
import { receiverKeys, type FrameKeys, type FrameSource, type SenderKeys } from './keys'
import type { P2pFrameKeys } from './p2p_keys'
import { RelaySender, type SenderTune } from './sender'
import { isRecord } from '../bytes'
import type { Cancel } from '../clock'
import { time } from '../platform/time'
import { VOICE_USER_LIMIT_MAX } from '../voice_capacity'
import { jsonObject, jsonOr } from '../schema'
import { binarySfuFrame, sendSfuFrame, SFU_PROTOCOL } from './protobuf'

// What a call through the media server belongs to, as the server's `join` frame names it.
export type SfuTargetJson =
  | { kind: 'voice'; channel_id: number }
  | { kind: 'dm'; dm_id: number }
  | { kind: 'p2p'; rid: string }

export type P2pSfuTarget = Extract<SfuTargetJson, { kind: 'p2p' }>
export type HostedSfuTarget = Exclude<SfuTargetJson, { kind: 'p2p' }>

// The keys a call seals its frames with. With `from`, the frames of each participant (by its
// server `sid`) open only under that participant's keys.
export interface SfuKeys extends FrameKeys {
  from?(sid: string): FrameKeys
}

// What a client asks of the server's video for it: at most quality `q` of one participant's
// camera, or of its screen, and `rest` of every video track without an entry ('off': none).
export type Quality = 'h' | 'm' | 'l' | 'off'
export interface Layers {
  last?: number
  rest: Quality
  want: { sid: number; q: Quality; screen?: true }[]
}

// The camera goes out in three layers, low to high; the server forwards one to each listener.
export const SIMULCAST: RTCRtpEncodingParameters[] = [
  { rid: 'l', scaleResolutionDownBy: 4, maxBitrate: 150_000 },
  { rid: 'm', scaleResolutionDownBy: 2, maxBitrate: 500_000 },
  { rid: 'h', maxBitrate: 1_500_000 },
]

export type VideoSource = 'camera' | 'screen'

export type { SenderTune } from './sender'

export const JOIN_TIMEOUT_MS = 15_000
export const DISCONNECT_TIMEOUT_MS = 5_000
// The server allows at most 4 MiB per signaling frame. Offers normally wait for an answer.
const FRAME_MAX = 4 * 1024 * 1024
const STEPS_MAX = 8

const RANK: Record<Quality, number> = { off: 0, l: 1, m: 2, h: 3 }

// The best of some wishes for one track; null when nobody wants it.
export const bestQuality = (wishes: readonly (Quality | undefined)[]): Quality | null => {
  let best: Quality = 'off'
  for (const q of wishes) if (q !== undefined && RANK[q] > RANK[best]) best = q
  return best === 'off' ? null : best
}

// Whose track a forwarded one is, by its stream id: the publisher's `sid`, then `-screen` on
// what belongs to its screen. Anything else after the `sid` is a kind this client doesn't know.
export const readStream = (
  kind: string,
  stream: string
): { sid: string; source: FrameSource } | null => {
  if (kind !== 'audio' && kind !== 'video') return null
  const match = /^([1-9][0-9]{0,15})(-screen)?$/.exec(stream)
  if (!match || !Number.isSafeInteger(Number(match[1]))) return null
  const [, sid, role] = match
  const audio = kind === 'audio'
  if (role === undefined) return { sid, source: audio ? 'audio' : 'camera' }
  return { sid, source: audio ? 'screen_audio' : 'screen' }
}

// What a call shows of the others' video: each camera at most at a quality, and the screens it
// watches. The server sends nothing else.
export interface VideoWishes {
  cameras: ReadonlyMap<string, Quality>
  screens: ReadonlySet<string>
}

// How often a call can send its wishes to the server.
export const LAYERS_EVERY_MS = 250

// Why a connection to the media server ended: it was left, the server refused or dropped it, or
// its socket closed.
export type SfuEnd = { why: 'left' } | { why: 'refused'; message: string } | { why: 'closed' }

export interface SocketLike {
  readonly protocol?: string
  send(data: string | Uint8Array<ArrayBuffer>): void
  close(): void
  onopen: (() => void) | null
  onmessage: ((e: { data: unknown }) => void) | null
  onclose: (() => void) | null
}

export interface SfuDeps {
  // A socket to the media server, signed in: it sends the session's `auth` frame itself.
  socket(legacy?: boolean): SocketLike
  peer(config: RTCConfiguration): RTCPeerConnection
}

// One server frame, read at the edge: unknown types and fields are ignored.
export type SfuFrame =
  | { type: 'joined'; sid: number; sdp: string; subscriptions?: true }
  | { type: 'subscriptions'; tracks: Subscription[] }
  | { type: 'offer'; sdp: string }
  | { type: 'answer'; sdp: string }
  | { type: 'peer'; sid: number; user: string | null; subscriptions?: true }
  | { type: 'gone'; sid: number }
  | { type: 'error'; message: string; capacity: boolean }
  | { type: 'left' }

const int = (x: unknown): x is number => typeof x === 'number' && Number.isSafeInteger(x) && x > 0
const text = (x: unknown, max = FRAME_MAX): x is string =>
  typeof x === 'string' && x.length > 0 && x.length <= max

function textSfuFrame(raw: unknown) {
  if (!text(raw)) return null
  if (raw.length * 3 > FRAME_MAX && new TextEncoder().encode(raw).length > FRAME_MAX) return null
  return jsonOr(raw, jsonObject, null)
}

export const readSfuFrame = (raw: unknown, protocol?: string): SfuFrame | null => {
  const v = protocol === SFU_PROTOCOL ? binarySfuFrame(raw, FRAME_MAX) : textSfuFrame(raw)
  if (!v) return null
  const selected = v.subscriptions === true ? { subscriptions: true as const } : {}
  switch (v.type) {
    case 'subscriptions': {
      const tracks = subscriptions(v.tracks)
      return tracks && { type: 'subscriptions', tracks }
    }
    case 'joined':
      return int(v.sid) && text(v.sdp)
        ? { type: 'joined', sid: v.sid, sdp: v.sdp, ...selected }
        : null
    case 'offer':
    case 'answer':
      return text(v.sdp) ? { type: v.type, sdp: v.sdp } : null
    case 'peer':
      return int(v.sid) && (v.user === null || text(v.user, 256))
        ? { type: 'peer', sid: v.sid, user: v.user, ...selected }
        : null
    case 'gone':
      return int(v.sid) ? { type: 'gone', sid: v.sid } : null
    case 'error':
      return text(v.message, 2048)
        ? {
            type: 'error',
            message: v.message,
            capacity: isRecord(v.reason) && v.reason.kind === 'capacity',
          }
        : null
    case 'left':
      return { type: 'left' }
    default:
      return null
  }
}

// A call through the instance's media server: one peer connection that sends each track once
// and gets everyone else's. With `keys`, every frame is sealed before it leaves and opened after
// it arrives, so the server forwards frames it can't read.
export class SfuClient {
  private receivers = new Receivers()
  private retireCbs: ((sid: string, t: MediaStreamTrack, source: FrameSource) => void)[] = []
  private ws: SocketLike | null = null
  private pc: RTCPeerConnection | null = null
  private keys: SfuKeys | undefined
  private steps: Promise<void> = Promise.resolve()
  private pending = 0
  private stepDeadline: Cancel | null = null
  private answered = false
  private disconnected: Cancel | null = null
  private senders: Partial<Record<FrameSource, RelaySender>> = {}
  private deadline: Cancel | null = null
  private guards: Cancel[] = []
  private trackCbs: ((from: string, t: MediaStreamTrack, source: FrameSource) => void)[] = []
  private peerCbs: ((sid: string, user: string | null, selected: boolean) => void)[] = []
  private goneCbs: ((sid: string) => void)[] = []
  private endCbs: ((end: SfuEnd) => void)[] = []
  private joined: { done: () => void; fail: (e: Error) => void } | null = null
  private ended = false
  sid: string | null = null

  constructor(
    private deps: SfuDeps,
    private config: RTCConfiguration = {}
  ) {}

  onTrack(cb: (from: string, t: MediaStreamTrack, source: FrameSource) => void) {
    this.trackCbs.push(cb)
  }

  onRetire(cb: (sid: string, t: MediaStreamTrack, source: FrameSource) => void) {
    this.retireCbs.push(cb)
  }

  onPeer(cb: (sid: string, user: string | null, selected: boolean) => void) {
    this.peerCbs.push(cb)
  }

  onGone(cb: (sid: string) => void) {
    this.goneCbs.push(cb)
  }

  onEnd(cb: (end: SfuEnd) => void) {
    this.endCbs.push(cb)
  }

  // A P2P call always seals its frames: the server is not one of its participants.
  join(target: P2pSfuTarget, keys: SfuKeys): Promise<void>
  join(target: HostedSfuTarget, keys?: SfuKeys): Promise<void>
  join(target: SfuTargetJson, keys?: SfuKeys): Promise<void> {
    if (this.ended || this.pc) return Promise.reject(new Error('Relay already opened or closed'))
    if (target.kind === 'p2p' && !keys) return Promise.reject(new Error('Missing frame keys'))
    try {
      return this.open(target, keys)
    } catch (error) {
      this.end({ why: 'closed' })
      return Promise.reject(error)
    }
  }

  private open(target: SfuTargetJson, keys?: SfuKeys): Promise<void> {
    this.keys = keys
    const pc = this.deps.peer({
      ...this.config,
      ...(keys ? frameConfig() : {}),
      bundlePolicy: 'max-bundle',
    })
    this.pc = pc
    const failed = () => this.end({ why: 'closed' })
    this.outgoing(pc, 'audio')
    this.outgoing(pc, 'camera')
    const screenReceiver = this.outgoing(pc, 'screen')
    screenReceiver.track.enabled = false
    pc.ontrack = e => {
      // The screen m-line establishes video reception but never binds a publication.
      if (e.receiver === screenReceiver) return
      const stream = e.streams[0]?.id
      const selected = this.receivers.publisher(e.receiver)
      const from = selected
        ? { sid: String(selected.sid), source: selected.source }
        : stream === undefined
          ? null
          : readStream(e.track.kind, stream)
      const keys = this.keys
      if (keys && !selected)
        this.guards.push(protectReceiver(e.receiver, (from && keys.from?.(from.sid)) || keys))
      if (from) for (const cb of this.trackCbs) cb(from.sid, e.track, from.source)
    }
    pc.onconnectionstatechange = () => this.connection()
    const ws = this.deps.socket()
    this.deadline = time().after(JOIN_TIMEOUT_MS, failed)
    const joined = new Promise<void>((done, fail) => (this.joined = { done, fail }))
    this.signal(ws, pc, target)
    return joined
  }

  private signal(ws: SocketLike, pc: RTCPeerConnection, target: SfuTargetJson, legacy = false) {
    this.ws = ws
    let opened = false
    ws.onopen = () => {
      opened = true
      this.step(async () => {
        const offer = await pc.createOffer()
        if (this.ended) return
        await pc.setLocalDescription(offer)
        const sdp = pc.localDescription?.sdp
        if (this.ended) return
        if (!sdp) throw new Error('No offer')
        sendSfuFrame(ws, { type: 'join', target, sdp, subscriptions: true })
      })
    }
    ws.onmessage = e => {
      const frame = readSfuFrame(e.data, ws.protocol)
      if (frame) this.frame(frame)
    }
    ws.onclose = () => {
      if (this.ended || this.ws !== ws) return
      // Browsers reject an upgrade if an old server ignores the offered
      // protocol. Retry only before auth, within the original join deadline.
      if (!opened && !legacy && ws.protocol === '') {
        try {
          return this.signal(this.deps.socket(true), pc, target, true)
        } catch {
          // The connection may already be gone.
        }
      }
      this.end({ why: 'closed' })
    }
  }

  private outgoing(pc: RTCPeerConnection, source: FrameSource) {
    const audio = source === 'audio' || source === 'screen_audio'
    const { sender, receiver } = pc.addTransceiver(audio ? 'audio' : 'video', {
      // Negotiating the first incoming video after audio is already playing
      // silences the first microphone in Chromium. Establish both directions
      // on the screen slot up front. Only recvonly slots carry received media.
      direction: source === 'screen' ? 'sendrecv' : 'sendonly',
      ...(source === 'camera' ? { sendEncodings: SIMULCAST } : {}),
    })
    // Install the sender's transform before its first offer, including on replacements.
    if (this.keys) this.guards.push(protectSender(sender, this.keys.forSender(source)))
    this.senders[source] = new RelaySender(sender, () => this.end({ why: 'closed' }))
    return receiver
  }

  // Sends `track` through the server, sealed when the call has keys (its sender was guarded at
  // join); the client owns it from now on and stops it on leave.
  async publish(track: MediaStreamTrack, source: FrameSource = 'audio'): Promise<RTCRtpSender> {
    const audio = this.senders?.audio
    if (!audio || source !== 'audio' || track.kind !== 'audio') {
      track.stop()
      throw new Error('No audio sender available')
    }
    await audio.replace(track)
    if (this.ended) throw new Error('The call ended')
    return audio.sender
  }

  // The stats of the connection to the server; null before it is up.
  async stats(): Promise<Iterable<unknown> | null> {
    const report = await this.pc?.getStats()
    return report ? [...report.values()] : null
  }

  // Sends `track` (the client owns it from now on) as the camera or the screen, or nothing.
  // `tune` then sets what its sender may spend.
  async send(
    source: VideoSource | 'screen_audio',
    track: MediaStreamTrack | null,
    tune?: SenderTune
  ) {
    const sender = this.senders?.[source]
    if (!sender) return track?.stop()
    await sender.replace(track, tune)
  }

  // What this listener wants of the others' video, once it joined.
  layers(l: Layers) {
    if (this.ended || this.sid === null) return
    try {
      if (this.ws) sendSfuFrame(this.ws, { type: 'layers', ...l })
    } catch {
      this.end({ why: 'closed' })
    }
  }

  leave() {
    if (this.ended) return
    try {
      if (this.ws) sendSfuFrame(this.ws, { type: 'leave' })
    } catch {
      // Already closed.
    }
    this.end({ why: 'left' })
  }

  // The answer and the connected event can arrive in either order. Until both arrive,
  // the existing mesh still carries the call, even if the first ontrack has fired.
  private connection() {
    const state = this.pc?.connectionState
    if (state === 'failed' || state === 'closed') return this.end({ why: 'closed' })
    if (state === 'connected') {
      this.disconnected?.()
      this.disconnected = null
      if (this.answered && this.joined) {
        this.deadline?.()
        this.deadline = null
        this.joined.done()
        this.joined = null
      }
    } else if (!this.joined && !this.ended && !this.disconnected) {
      this.disconnected = time().after(DISCONNECT_TIMEOUT_MS, () => this.end({ why: 'closed' }))
    }
  }

  private step(fn: () => Promise<void>) {
    if (this.ended) return
    if (this.pending >= STEPS_MAX) return this.end({ why: 'closed' })
    this.pending += 1
    this.steps = this.steps.then(async () => {
      if (this.ended) return
      this.stepDeadline = time().after(JOIN_TIMEOUT_MS, () => this.end({ why: 'closed' }))
      try {
        await fn()
      } catch {
        this.end({ why: 'closed' })
      } finally {
        this.pending -= 1
        this.stepDeadline?.()
        this.stepDeadline = null
      }
    })
  }

  private async offerReceivers(pc: RTCPeerConnection, ws: SocketLike, addedSender = false) {
    const offer = await this.receivers.offer(
      pc,
      (p, t) => {
        for (const cb of this.retireCbs) cb(String(p.sid), t, p.source)
      },
      (p, receiver) => {
        const keys = this.keys
        return keys ? protectReceiver(receiver, keys.from?.(String(p.sid)) ?? keys) : undefined
      },
      addedSender
    )
    if (offer && !this.ended) sendSfuFrame(ws, offer)
  }

  private frame(f: SfuFrame) {
    const { pc, ws } = this
    if (!pc || !ws || this.ended) return
    switch (f.type) {
      case 'joined':
        if (!this.joined || this.sid !== null) return
        this.sid = String(f.sid)
        this.step(async () => {
          await pc.setRemoteDescription({ type: 'answer', sdp: f.sdp })
          if (this.ended) return
          // Earlier servers treat every audio m-line as a microphone. Only add
          // the share's audio after this server confirms the new negotiation.
          if (f.subscriptions) {
            this.outgoing(pc, 'screen_audio')
            await this.offerReceivers(pc, ws, true)
          }
          this.answered = true
          this.connection()
        })
        return
      case 'offer':
        this.step(async () => {
          await pc.setRemoteDescription({ type: 'offer', sdp: f.sdp })
          if (this.ended) return
          const answer = await pc.createAnswer()
          if (this.ended) return
          await pc.setLocalDescription(answer)
          const sdp = pc.localDescription?.sdp
          if (sdp && !this.ended) sendSfuFrame(ws, { type: 'answer', sdp })
        })
        return
      case 'subscriptions':
        if (!this.sid) return
        this.receivers.select(f.tracks)
        this.step(() => this.offerReceivers(pc, ws))
        return
      case 'answer':
        this.step(async () => {
          await pc.setRemoteDescription({ type: 'answer', sdp: f.sdp })
          if (!this.ended) await this.offerReceivers(pc, ws)
        })
        return
      case 'peer':
        for (const cb of this.peerCbs) cb(String(f.sid), f.user, !!f.subscriptions)
        return
      case 'gone':
        for (const cb of this.goneCbs) cb(String(f.sid))
        return
      case 'error':
        if (this.joined || f.capacity) this.end({ why: 'refused', message: f.message })
        return
      case 'left':
        this.end({ why: 'closed' })
        return
    }
  }

  private end(end: SfuEnd) {
    if (this.ended) return
    this.ended = true
    const joined = this.joined
    this.joined = null
    if (joined) joined.fail(new Error(end.why === 'refused' ? end.message : 'The call ended'))
    this.deadline?.()
    this.deadline = null
    this.stepDeadline?.()
    this.stepDeadline = null
    this.disconnected?.()
    this.disconnected = null
    for (const sender of Object.values(this.senders)) sender.close()
    this.senders = {}
    this.receivers.close()
    for (const stop of this.guards.splice(0)) stop()
    if (this.pc) {
      this.pc.ontrack = null
      this.pc.onconnectionstatechange = null
    }
    for (const t of this.pc?.getReceivers() ?? []) t.track.stop()
    this.pc?.close()
    this.pc = null
    this.keys = undefined
    if (this.ws) {
      this.ws.onopen = null
      this.ws.onclose = null
      this.ws.onmessage = null
      this.ws.close()
      this.ws = null
    }
    for (const cb of this.endCbs) cb(end)
  }
}

// What a call needs from the media server: join with the microphone, send and ask for video,
// and leave.
export interface SfuLink {
  join(mic: MediaStreamTrack): Promise<void>
  microphone?(mic: MediaStreamTrack): Promise<void>
  leave(): void
  // Sends a copy of the camera or the screen through the server (null: stops it), within the
  // budget `tune` gives its sender.
  send(
    source: VideoSource | 'screen_audio',
    track: MediaStreamTrack | null,
    tune?: SenderTune
  ): Promise<void>
  // The video the call shows now; the server sends only that.
  show(wishes: VideoWishes): void
  // Applies new, withdrawn and conflicting publisher identities to live tracks.
  refresh(): void
  // The stats of the connection to the server; null before it is up.
  stats?(): Promise<Iterable<unknown> | null>
}

// What the media server tells a call: someone's microphone, camera or screen arrived, someone
// left, or the server is gone.
export interface SfuEvents {
  // Called again on a roster change, including for tracks that arrived early.
  accepts?(user: string): boolean
  peer?(user: string, selected: boolean): void
  retire?(user: string, t: MediaStreamTrack, source: FrameSource): void
  track(user: string, t: MediaStreamTrack, source: FrameSource): void
  gone(user: string): void
  ended(): void
}

export interface SfuLinkOptions {
  keys?: SfuKeys
  // A call's own frame keys: each participant's frames open only under the keys of the person
  // the server names for its sid.
  seal?: P2pFrameKeys
  userOf?: (sid: string) => string | null
}

// A call's link through `client`: tracks are named by the participant's `sid`, which `peer`
// frames (or `userOf`, for calls whose server names nobody) turn into the call's user names.
export function sfuLink(
  client: SfuClient,
  target: P2pSfuTarget,
  events: SfuEvents,
  opts: SfuLinkOptions & ({ keys: SfuKeys } | { seal: P2pFrameKeys })
): SfuLink
export function sfuLink(
  client: SfuClient,
  target: HostedSfuTarget,
  events: SfuEvents,
  opts?: SfuLinkOptions
): SfuLink
export function sfuLink(
  client: SfuClient,
  target: SfuTargetJson,
  events: SfuEvents,
  opts: SfuLinkOptions = {}
): SfuLink {
  const users = new Map<string, string>()
  // Keep one current track per source even after delivery. A signed publisher
  // can disappear or move to another device without a server 'gone' frame.
  const publishers = new Map<
    string,
    {
      user: string | null
      selected: boolean
      tracks: Map<FrameSource, MediaStreamTrack>
    }
  >()
  const owner = new Map<string, string>()
  const observe = (sid: string) => {
    let p = publishers.get(sid)
    if (!p && publishers.size < VOICE_USER_LIMIT_MAX) {
      p = { user: null, selected: false, tracks: new Map() }
      publishers.set(sid, p)
    }
    return p
  }
  // A peer call names its publishers only through signed device announcements.
  // A server-provided name must never override a missing or conflicting claim.
  const named = (sid: string) => {
    if (!publishers.has(sid)) return null
    const user = target.kind === 'p2p' ? opts.userOf?.(sid) : users.get(sid)
    return user && events.accepts?.(user) !== false ? user : null
  }
  const seal = opts.seal
  const rotations = new Set<Cancel>()
  // The sender keys a join takes at once (microphone, camera, screen and its audio).
  let pool: SenderKeys[] = []
  const keys: SfuKeys | undefined =
    opts.keys ??
    (seal && {
      forSender: source => pool.shift() ?? seal.forSender(source),
      get: (id, instance) => seal.get(id, instance),
      onRotate: cb => seal.onRotate(cb),
      from: sid =>
        receiverKeys(
          seal.of(() => named(sid)),
          rotations
        ),
    })
  let wishes: VideoWishes | null = null
  let up = false
  let ended = false
  let sent = ''
  let sentAt = -Infinity
  let due: Cancel | null = null
  // Tells the server the wishes in its own ids, when they changed, at most every so often.
  const tell = () => {
    if (!wishes || !up || due) return
    const wait = sentAt + LAYERS_EVERY_MS - time().elapsed()
    if (wait > 0) {
      due = time().after(wait, () => {
        due = null
        tell()
      })
      return
    }
    const want: Layers['want'] = []
    for (const [sid, { user }] of publishers) {
      if (user === null) continue
      const q = wishes.cameras.get(user)
      if (q !== undefined && q !== 'off') want.push({ sid: Number(sid), q })
      if (want.length === LAYERS_MAX) break
      if (wishes.screens.has(user)) want.push({ sid: Number(sid), q: 'h', screen: true })
      if (want.length === LAYERS_MAX) break
    }
    const frame: Layers = { rest: 'off', want }
    const key = JSON.stringify(frame)
    if (key === sent) return
    sent = key
    sentAt = time().elapsed()
    client.layers(frame)
  }
  const withdraw = (sid: string) => {
    const p = publishers.get(sid)
    if (!p?.user) return
    const user = p.user
    p.user = null
    if (owner.get(user) !== sid) return
    owner.delete(user)
    events.gone(user)
  }
  const flush = (sid: string, changed?: FrameSource) => {
    const p = publishers.get(sid)
    if (!p) return
    const user = named(sid)
    if (user === p.user && changed === undefined) return
    if (user !== p.user) {
      withdraw(sid)
      if (!user) return
      const previous = owner.get(user)
      if (previous !== undefined) {
        users.delete(previous)
        withdraw(previous)
      }
      p.user = user
      owner.set(user, sid)
      events.peer?.(user, p.selected)
      changed = undefined
    }
    if (!user) return
    for (const [source, t] of p.tracks) {
      if (t.readyState === 'ended') p.tracks.delete(source)
      else if (changed === undefined || source === changed) events.track(user, t, source)
    }
  }
  client.onPeer((sid, user, selected) => {
    const p = observe(sid)
    if (!p) return
    const changed = p.selected !== selected
    p.selected = selected
    if (p.user && changed && p.user === named(sid)) events.peer?.(p.user, selected)
    if (target.kind !== 'p2p') {
      if (user === null) users.delete(sid)
      else users.set(sid, user)
    }
    flush(sid)
    tell()
  })
  client.onTrack((sid, t, source) => {
    const p = observe(sid)
    if (!p || t.readyState === 'ended' || p.tracks.get(source) === t) return
    p.tracks.set(source, t)
    flush(sid, source)
    tell()
  })
  client.onRetire((sid, t, source) => {
    const p = publishers.get(sid)
    if (p?.tracks.get(source) !== t) return
    p.tracks.delete(source)
    if (p.user && owner.get(p.user) === sid) events.retire?.(p.user, t, source)
  })
  client.onGone(sid => {
    withdraw(sid)
    publishers.delete(sid)
    users.delete(sid)
    tell()
  })
  client.onEnd(end => {
    ended = true
    up = false
    publishers.clear()
    owner.clear()
    users.clear()
    wishes = null
    for (const release of rotations) release()
    rotations.clear()
    due?.()
    due = null
    if (end.why !== 'left') events.ended()
  })
  return {
    join: async mic => {
      try {
        if (seal) pool = await seal.take(4)
        if (ended) throw new Error('The call ended')
        if (target.kind === 'p2p') {
          if (!keys) throw new Error('A P2P call seals its frames')
          await client.join(target, keys)
        } else await client.join(target, keys)
        await client.publish(mic)
        if (ended) throw new Error('The call ended')
        up = true
        tell()
      } catch (error) {
        mic.stop()
        client.leave()
        throw error
      } finally {
        for (const spare of pool.splice(0)) spare.release?.()
      }
    },
    microphone: async mic => {
      await client.publish(mic)
    },
    leave: () => client.leave(),
    stats: () => client.stats(),
    refresh: () => {
      for (const sid of publishers.keys()) flush(sid)
      tell()
    },
    send: (source, track, tune) => client.send(source, track, tune),
    show: next => {
      wishes = next
      tell()
    },
  }
}
