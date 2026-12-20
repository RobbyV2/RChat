import { noCandidates, requireIce, routeIce, webProxy } from './net/browser'
import { inShell } from './platform/desktop'
import type { InstanceConnection } from './instances'
import type { IceCache } from './ice'
import { SpeakingDetector } from './vad'
import { CallReports, type ReportSource } from './call_reports'
import { linkQuality, type LinkQuality } from './voice_layout'
import { VOICE_USER_LIMIT_MAX } from './voice_capacity'
import {
  captureScreen,
  retuneCapture,
  stopScreen,
  syncStream,
  tuneScreen,
  type ScreenCapture,
  type SendBudget,
  type ShareSource,
} from './screen'
import {
  CandidateQueue,
  CONNECT_TIMEOUT_MS,
  descriptionAction,
  mayOffer,
  MediaChoices,
  mergeStatus,
  newSid,
  RECOVER_GRACE_MS,
  RESTART_DEBOUNCE_MS,
  sameScope,
  NegotiationSteps,
  setOutputTrack,
  sidAction,
  SLOT_KIND,
  slotLayout,
  SLOTS,
  statusOf,
  type MediaStatus,
  type MediaSelection,
  type RemoteSid,
  type SignalScope,
  type Slot,
} from './negotiation'
import type { RtcPayload, VoiceMsg } from './types'
import { readPayload } from './rtc_payload'
import { captureId, MediaWatch, type WatchSource } from './media_watch'
import { PreviewPicture, PreviewTurn, previewBudget, type PreviewDeps } from './share_preview'
import { cause, label, logError } from './log'
import { time } from './platform/time'
import type { Cancel } from './clock'
import type { MicGateView } from './mic_gate'
import type { MicSource } from './mic'
import { CallInputs, pickCamera } from './call_inputs'
import {
  e2eeSupported,
  frameConfig,
  framesSealable,
  protectReceiver,
  protectSender,
} from './sfu/e2ee'
import { receiverKeys, type FrameKeys, type FrameSource, type SenderKeys } from './sfu/keys'
import { P2pFrameKeys, type OwnKey } from './sfu/p2p_keys'
import { fromBase64Url, toBase64Url } from './bytes'
import {
  bestQuality,
  type Quality,
  type SfuEvents,
  type SfuLink,
  type VideoSource,
} from './sfu/client'
import { TransportHold, transportFor, type Transport } from './sfu/switch'

// The keys a call's links seal and open frames with: senders per source, and the frames of one
// peer per link.
export interface LinkKeys {
  forSender: FrameKeys['forSender']
  from(username: string): FrameKeys
}

// How a call's links carry media: sealed with `keys` (none: every link is plain), except the
// links to the people in `plain`, which carry plain media; nothing is sent to `withheld`.
export interface CallLinks {
  keys: LinkKeys | null
  plain: readonly string[]
  withheld: readonly string[]
}

const SOURCE_OF: Record<Slot, FrameSource> = {
  mic: 'audio',
  cam: 'camera',
  screen: 'screen',
  screenAudio: 'screen_audio',
}

// A call whose links have no keys of their own seals its frames with its own (`fk` signals): how
// long the side that offers waits to hear whether the other side sends one, before it makes a
// plain link (an older app sends none); and how many sender transforms the call keeps keyed.
export const HELLO_WAIT_MS = 2000
const ROTATE_RETRY_MS = 5_000
const AUTO_SENDERS_MAX = (VOICE_USER_LIMIT_MAX + 1) * SLOTS.length

const keyOut = (k: OwnKey) => ({ id: k.id, k: toBase64Url(k.k) })
// Keep recent session ids for delayed packets, including across a quick rejoin.
const RETIRED_PER_PEER = 16

// The call's timers as frame keys take them.
const rtcClock = {
  now: () => time().elapsed(),
  set: (fn: () => void, ms: number) => time().after(ms, fn),
  clear: (c: unknown) => (c as Cancel | null)?.(),
}

export type RtcTarget =
  | { channelId: number; dmId?: undefined; p2pRoom?: undefined; ch?: undefined }
  | { dmId: number; channelId?: undefined; p2pRoom?: undefined; ch?: undefined }
  | { p2pRoom: string; ch?: string; channelId?: undefined; dmId?: undefined }

// How a call's negotiation reaches the other side: `send` delivers one payload to `to` for the
// session `target`; the receiving side hands it to onSignal with the scope it arrived for. The
// instance signaler rides the WS (`rtc_signal`); the P2P one (p2p/signal.ts) the encrypted
// session with the contact.
export interface Signaler {
  send(to: string, target: RtcTarget, payload: RtcPayload): void
}

// Today's signaling through the instance: an `rtc_signal` over the WS.
export const wsSignaler = (sendVoice: (msg: VoiceMsg) => unknown): Signaler => ({
  send: (to, target, payload) =>
    void sendVoice({
      type: 'rtc_signal',
      to,
      channel_id: target.channelId ?? null,
      dm_id: target.dmId ?? null,
      payload,
    }),
})

// Thrown by join() when a later join or leave started while it waited for the
// microphone; the caller has nothing left to do.
export class JoinAborted extends Error {
  constructor() {
    super('Voice join superseded')
  }
}

type Timer = Cancel

interface Peer {
  user: string
  pc: RTCPeerConnection
  target: RtcTarget
  polite: boolean
  remoteSid: RemoteSid
  makingOffer: boolean
  ignoreOffer: boolean
  negotiated: boolean
  offeredAt: number
  steps: NegotiationSteps
  candidates: CandidateQueue<RTCIceCandidateInit>
  // The transceivers we send each slot on.
  slots: Partial<Record<Slot, RTCRtpTransceiver>>
  send: (payload: RtcPayload) => void
  watchdog: Timer | null
  grace: Timer | null
  stream: MediaStream | null
  screen: MediaStream | null
  muted: boolean
  // The peer said its own media state on this connection.
  told: boolean
  camOn: boolean
  screenOn: boolean
  shareId: string | null
  watch: MediaWatch
  // Still pictures of a share for whoever is not watching it: ours for them, theirs for us.
  turn: PreviewTurn
  picture: PreviewPicture
  speaking: boolean
  // Whether the other side sends its frame key in this call (null until it sent one or offered
  // without one), and the wait for that before the side that offers makes its slots.
  keyed: boolean | null
  hello: Timer | null
  helloSent: boolean
  // The sender keys this link's slots take, on a link sealed with the call's own keys.
  pool: SenderKeys[]
  guards: Set<Cancel>
}

export interface PeerView {
  stream: MediaStream | null
  screen: MediaStream | null
  muted: boolean
  camOn: boolean
  screenOn: boolean
  shareId: string | null
  // A still picture of their share, while we are not watching it and one was kept.
  picture: string | null
}

interface Detector {
  dispose?(): void
  onSpeak: (id: string, speaking: boolean) => void
  watch(id: string, stream: MediaStream): void
  unwatch(id: string): void
  clear(): void
}

// The instance's media server as one call sees it.
export interface SfuPlan {
  // Whether the server can carry calls of `target` now: the instance offers it and it is on.
  offered(target: RtcTarget): boolean
  // The server is used above this many people.
  at(): number
  // Whether the call's frames must be sealed end to end before they leave the device.
  e2ee(target: RtcTarget): 'none' | 'required'
  // Whether `user` can take its media from the server (default: yes).
  peerOk?(target: RtcTarget, user: string): boolean
  // Which call on the server the call joins now; a change moves it there (default: one).
  session?(target: RtcTarget): string
  // `seal`: the call's own frame keys, when its frames are sealed with them.
  open(target: RtcTarget, events: SfuEvents, seal?: P2pFrameKeys): SfuLink
}

// A participant stays on the server even when no receiver is selected.
// Older participants still exchange a screen's audio over their mesh link.
interface ServerLink {
  link: SfuLink
  session: string
  mic: MediaStreamTrack
  up: boolean
  members: Map<
    string,
    { selected: boolean; tracks: Partial<Record<FrameSource, MediaStreamTrack>> }
  >
}

export type RtcOptions = ({ signaler: Signaler } | { send: (msg: VoiceMsg) => unknown }) & {
  // The instance ICE config or the relay plan resolved for a P2P call, for the leg with `user`.
  ice: (user: string) => RTCConfiguration
  // Push to talk: the microphone sends only while this is open.
  gate: MicGateView
  // Where the call gets its microphone.
  mic: MicSource
  // How this device shares a screen, inside what the call's instance lets a share send.
  screen: ShareSource
  mediaFor?: (target: RtcTarget) => MediaSelection
  detector?: Detector
  // Keeps a frame an incoming slot gets after a request as a picture (the browser's way, unless
  // given).
  grabFrame?: PreviewDeps['grab']
  connectTimeoutMs?: number
  graceMs?: number
  restartDebounceMs?: number
  sfu?: SfuPlan
}

export class RtcManager {
  private peers = new Map<string, Peer>()
  private me: string | null = null
  private target: RtcTarget | null = null
  private sid = ''
  private gen = 0
  private choices = new MediaChoices()
  private readonly mediaFor: RtcOptions['mediaFor']
  private retired = new Map<string, Set<string>>()
  private early = new Map<string, MediaStatus & { legacy: boolean }>()
  local: MediaStream | null = null
  videoTrack: MediaStreamTrack | null = null
  private cameraId: string | null = null
  screen: ScreenCapture | null = null
  screenStream: MediaStream | null = null
  shareId: string | null = null
  muted = false
  localSpeaking = false
  private reports = new CallReports()
  private detector: Detector
  private signaler: Signaler
  private frames: LinkKeys | null = null
  // The call's own frame keys, when its links have none (`frames`) and this device seals; and the
  // people who sent one before we had a link with them.
  private auto: P2pFrameKeys | null = null
  private rotating: Promise<boolean> | null = null
  private rotationRetry: Cancel | null = null
  private sharedKey = false
  private rotateAgain = false
  private autoLinks: LinkKeys | null = null
  private keyedEarly = new Set<string>()
  private plainTo = new Set<string>()
  private withheld = new Set<string>()
  private readonly protectedLinks = new WeakSet<RTCRtpTransceiver>()
  private readonly ice: (user: string) => RTCConfiguration
  private readonly gate: MicGateView
  private readonly micFrom: MicSource
  private inputs: CallInputs | null = null
  private readonly shareFrom: ShareSource
  private offShare: Cancel | null = null
  private readonly grabFrame: RtcOptions['grabFrame']
  private connectTimeoutMs: number
  private graceMs: number
  private restartDebounceMs: number
  private readonly sfuPlan: SfuPlan | undefined
  private server: ServerLink | null = null
  private views = new Map<symbol, ReadonlyMap<string, Quality>>()
  private hold = new TransportHold()
  private holdWake: Cancel | null = null
  onChange: () => void = () => {}
  // What the room's roster says about a peer's mic: a connection starts from it and follows it
  // until the peer says its state itself.
  heardMuted: (user: string) => boolean = () => false

  constructor(opts: RtcOptions) {
    this.signaler = 'signaler' in opts ? opts.signaler : wsSignaler(opts.send)
    // A sealed call's links are made so their frames can be transformed.
    this.ice = user => {
      const config = routeIce(opts.ice(user)) ?? noCandidates()
      return this.sealed(user) ? { ...config, ...frameConfig() } : config
    }
    this.mediaFor = opts.mediaFor
    this.gate = opts.gate
    this.micFrom = opts.mic
    this.shareFrom = opts.screen
    this.grabFrame = opts.grabFrame
    this.detector = opts.detector ?? new SpeakingDetector()
    this.connectTimeoutMs = opts.connectTimeoutMs ?? CONNECT_TIMEOUT_MS
    this.graceMs = opts.graceMs ?? RECOVER_GRACE_MS
    this.restartDebounceMs = opts.restartDebounceMs ?? RESTART_DEBOUNCE_MS
    this.sfuPlan = opts.sfu
    this.detector.onSpeak = (id, speaking) => {
      if (id === this.me) this.localSpeaking = speaking
      else {
        const peer = this.peers.get(id)
        if (peer) peer.speaking = speaking
      }
      this.onChange()
    }
  }

  active(): boolean {
    return this.target !== null
  }

  noteMuted(user: string, muted: boolean) {
    const peer = this.peers.get(user)
    if (!peer || peer.told || peer.muted === muted) return
    peer.muted = muted
    this.onChange()
  }

  get sharing(): boolean {
    return this.screen !== null
  }

  // The share's system audio was left out; see shareAudio.
  get audioNote(): boolean {
    return this.screen?.audioNote ?? false
  }

  // The share carries the audio of what is shared.
  get sharingAudio(): boolean {
    return this.screen?.audio != null
  }

  anyShare(): boolean {
    return this.screen !== null || [...this.peers.values()].some(p => p.screenOn)
  }

  isSpeaking(user: string): boolean {
    return user === this.me ? this.localSpeaking : (this.peers.get(user)?.speaking ?? false)
  }

  // `links`: how the call's links seal their media.
  async join(me: string, target: RtcTarget, muted = false, links: CallLinks | null = null) {
    if (inShell() || webProxy.read()) requireIce(this.ice(me))
    this.leave()
    this.setLinks(links)
    const gen = this.gen
    if (framesSealable()) {
      const auto = new P2pFrameKeys(rtcClock, AUTO_SENDERS_MAX)
      this.auto = auto
      this.autoLinks = { forSender: s => auto.forSender(s), from: u => auto.of(() => u) }
    }
    const inputs = new CallInputs(this.micFrom, this.gate, muted)
    this.inputs = inputs
    const voice = target.channelId !== undefined || target.ch !== undefined
    const local = await inputs.open(voice ? 'join voice' : 'call').catch((e: unknown) => {
      if (gen !== this.gen) throw new JoinAborted()
      this.leave()
      throw e
    })
    if (gen !== this.gen) throw new JoinAborted()
    try {
      await this.auto?.ready(SLOTS.length)
    } catch (error) {
      if (gen !== this.gen) throw new JoinAborted()
      this.leave()
      throw error
    }
    if (gen !== this.gen) throw new JoinAborted()
    this.offShare = this.shareFrom.subscribe(() => this.retune())
    this.muted = muted
    this.me = me
    this.sid = newSid()
    this.target = target
    if (this.mediaFor) this.setMediaChoices(this.mediaFor(target))
    this.local = local
    inputs.attach({
      stream: local,
      choices: this.choices,
      camera: () => this.videoTrack,
      // Installing the new capture is synchronous. A stalled remote sender cannot
      // hold the device selection or the next local preview open.
      useCamera: track => {
        void this.setVideo(track).catch(error => logError('rtc camera', cause(error)))
      },
      useMic: () => {
        this.detector.watch(me, local)
        this.replaceServerMic()
        void this.each('rtc microphone', peer =>
          peer.steps.run(async () => {
            const sender = peer.slots.mic?.sender
            if (sender) await setOutputTrack(peer.pc, sender, this.trackFor('mic', peer))
          })
        )
        this.onChange()
      },
    })
    this.detector.watch(me, local)
    this.onChange()
  }

  dispose() {
    this.onChange = () => {}
    this.leave()
    this.detector.dispose?.()
  }

  leave() {
    this.gen += 1
    this.choices.cancelPickers()
    this.offShare?.()
    this.offShare = null
    this.detector.clear()
    this.holdWake?.()
    this.holdWake = null
    this.dropServer(false)
    this.hold.reset()
    for (const peer of this.peers.values()) this.close(peer)
    this.peers.clear()
    this.reports.cancel()
    this.retired.clear()
    this.early.clear()
    this.auto?.dispose()
    this.auto = null
    this.sharedKey = false
    this.rotationRetry?.()
    this.rotationRetry = null
    this.rotating = null
    this.rotateAgain = false
    this.autoLinks = null
    this.keyedEarly.clear()
    this.videoTrack?.stop()
    this.inputs?.close()
    this.inputs = null
    if (this.screen) stopScreen(this.screen)
    this.local = null
    this.videoTrack = null
    this.cameraId = null
    this.screen = null
    this.screenStream = null
    this.shareId = null
    this.me = null
    this.target = null
    this.setLinks(null)
    this.muted = false
    this.localSpeaking = false
    this.onChange()
  }

  get encrypted(): boolean {
    return this.frames !== null
  }

  private setLinks(links: CallLinks | null) {
    this.frames = links?.keys ?? null
    this.plainTo = new Set(links?.plain)
    this.withheld = new Set(links?.withheld)
  }

  // Whether the link with `user` seals its media: with the call's links' keys unless the person is
  // plain, else with the call's own keys when the other side sends one.
  private sealed(user: string) {
    const peer = this.peers.get(user)
    return this.frames !== null ? !this.plainTo.has(user) : !!peer && this.sealedTo(peer)
  }

  private sealedTo(peer: Peer) {
    return this.frames !== null ? !this.plainTo.has(peer.user) : this.sealsOwn() && !!peer.keyed
  }

  // Whether the call seals with its own keys now: its links have none of their own.
  private sealsOwn() {
    return this.frames === null && this.auto !== null
  }

  // Changes how the call's links carry media. A frame transform can't be added to or taken from
  // a link that already runs, so when any link changes between sealed and plain, every link is
  // made again under a new session; the other side follows the new session.
  relink(links: CallLinks) {
    const target = this.target
    if (!target) return
    const was = new Map([...this.peers.keys()].map(u => [u, this.sealed(u)]))
    const keysChanged = links.keys !== this.frames
    const held = this.withheld
    this.setLinks(links)
    if (keysChanged) {
      if (!this.sealsOwn()) this.rotationRetry?.()
      else if (this.sharedKey) this.rekey()
    }
    if (this.withheld.size || held.size) this.route()
    if (keysChanged || [...was].some(([u, sealed]) => sealed !== this.sealed(u))) {
      this.sid = newSid()
      for (const [user, peer] of [...this.peers]) {
        this.detector.unwatch(user)
        this.close(peer)
        this.peers.delete(user)
        this.connect(user, target).send({ muted: this.muted, ...this.mediaStatus() })
      }
      this.route()
      this.onChange()
      return
    }
    for (const user of new Set([...held, ...this.withheld])) {
      if (held.has(user) === this.withheld.has(user)) continue
      const peer = this.peers.get(user)
      if (!peer) continue
      void peer.steps
        .run(async () => {
          if (!this.current(user, peer)) return
          for (const slot of SLOTS) {
            const t = peer.slots[slot]
            if (t) await setOutputTrack(peer.pc, t.sender, this.trackFor(slot, peer))
          }
        })
        .catch(this.failed(user, peer, 'rtc withhold'))
    }
    this.onChange()
  }

  // Seals what a slot sends and opens what it receives from `user`, once per transceiver, before
  // any media flows on it.
  private guard(peer: Peer, slot: Slot, t: RTCRtpTransceiver) {
    const frames = this.frames ?? this.autoLinks
    if (!frames || !this.sealedTo(peer) || this.protectedLinks.has(t)) return
    try {
      const sender = this.frames ? this.frames.forSender(SOURCE_OF[slot]) : peer.pool.shift()
      if (!sender) throw new Error('Missing sender keys')
      peer.guards.add(protectSender(t.sender, sender))
      protectReceiver(t.receiver, receiverKeys(frames.from(peer.user), peer.guards))
      this.protectedLinks.add(t)
    } catch (error) {
      this.close(peer)
      throw error
    }
  }

  sync(users: string[], replaced?: ReadonlySet<string>) {
    if (!this.target) return
    const wanted = new Set(users.filter(u => u !== this.me))
    let left = false
    for (const [user, peer] of this.peers) {
      if (wanted.has(user) && !replaced?.has(user)) continue
      left ||= peer.helloSent
      this.server?.members.delete(user)
      this.early.delete(user)
      this.retire(user, peer)
      this.auto?.drop(user)
      this.keyedEarly.delete(user)
    }
    const joined = [...wanted].filter(user => !this.peers.has(user))
    if (left || (joined.length && this.sharedKey)) this.rekey()
    for (const user of joined) this.connect(user, this.target)
    this.route()
    this.onChange()
  }

  // How this call's media goes now.
  transport(): Transport {
    const server = this.server
    if (!server?.up) return 'mesh'
    return [...this.peers.keys()].every(u => server.members.has(u)) ? 'sfu' : 'hybrid'
  }

  // A site change can remove the media server without changing the roster.
  refreshTransport() {
    if (this.target) this.route()
  }

  // Moves the call to or from the media server when the number of people crossed its threshold,
  // at most once per hold-down.
  private route() {
    const plan = this.sfuPlan
    const target = this.target
    this.holdWake?.()
    this.holdWake = null
    if (!plan || !target) return
    // The hold-down applies to head count, never to permission or encryption changes.
    const encryption = this.sealsOwn() ? 'required' : plan.e2ee(target)
    const supported = e2eeSupported()
    if (
      !plan.offered(target) ||
      this.rotationRetry ||
      this.frames ||
      this.withheld.size ||
      (encryption === 'required' && !supported)
    ) {
      this.dropServer()
      this.hold.reset()
      return
    }
    const peersOk: boolean[] = []
    for (const peer of this.peers.values()) {
      const available = this.relayPeer(plan, target, peer.user)
      peersOk.push(available)
      if (!available && this.server) this.forgetPublisher(this.server, peer.user)
    }
    if (!peersOk.some(Boolean) && this.server) {
      this.dropServer()
      this.hold.reset()
      return
    }
    const want =
      transportFor({
        count: this.peers.size + 1,
        at: plan.at(),
        sfu: true,
        peersOk,
        e2ee: encryption,
        e2eeOk: supported,
      }) !== 'mesh'
    const now = time().elapsed()
    const use = this.hold.decide(want, now)
    if (use && this.server && this.server.session !== (plan.session?.(target) ?? '')) {
      this.dropServer()
      this.openServer(plan, target)
    } else if (use && !this.server) this.openServer(plan, target)
    else if (!use && this.server) this.dropServer()
    this.server?.link.refresh()
    this.wish()
    const wake = this.hold.wakeAt(want, now)
    if (wake !== null && !this.holdWake)
      this.holdWake = time().after(wake - now, () => this.route())
  }

  // A relay track can precede its roster entry, outlive a permission, or belong
  // to a link that negotiated different encryption. None replaces a mesh leg.
  private relayPeer(plan: SfuPlan, target: RtcTarget, user: string) {
    const peer = this.peers.get(user)
    return (
      !!peer &&
      peer.keyed !== null &&
      this.sealsOwn() === peer.keyed &&
      (plan.peerOk?.(target, user) ?? true)
    )
  }

  private forgetPublisher(server: ServerLink, user: string) {
    if (!server.members.delete(user)) return
    if (server.up) this.reroute(user)
  }

  private openServer(plan: SfuPlan, target: RtcTarget) {
    const mic = this.inputs?.relayMic()
    if (!mic) return
    let server: ServerLink | null = null
    const live = () => server !== null && this.server === server && this.target === target
    const events: SfuEvents = {
      accepts: user => live() && this.relayPeer(plan, target, user),
      peer: (user, selected) => {
        if (!live() || !server || !this.relayPeer(plan, target, user)) return
        const member = server.members.get(user)
        if (member?.selected === selected) return
        server.members.set(user, { selected, tracks: member?.tracks ?? {} })
        if (server.up) this.reroute(user)
      },
      track: (user, t, source) => {
        if (!live() || !server || !this.relayPeer(plan, target, user)) return
        const member = server.members.get(user) ?? { selected: false, tracks: {} }
        member.tracks[source] = t
        server.members.set(user, member)
        if (server.up) this.reroute(user)
      },
      retire: (user, t, source) => {
        if (!live() || !server) return
        const member = server.members.get(user)
        if (member?.tracks[source] !== t) return
        delete member.tracks[source]
        if (server.up) this.reroute(user)
      },
      gone: user => {
        if (live() && server) this.forgetPublisher(server, user)
      },
      ended: () => {
        if (live()) this.serverFailed()
      },
    }
    let link: SfuLink
    try {
      link = plan.open(target, events, this.sealsOwn() ? (this.auto ?? undefined) : undefined)
    } catch {
      this.inputs?.releaseRelay()
      this.hold.failed(time().elapsed())
      return
    }
    server = {
      link,
      session: plan.session?.(target) ?? '',
      mic,
      up: false,
      members: new Map(),
    }
    this.server = server
    const opened = server
    opened.link
      .join(mic)
      .then(() => {
        if (this.server !== opened) return
        opened.up = true
        if (opened.mic !== mic) this.publishMic(opened)
        for (const user of opened.members.keys()) this.reroute(user)
        void this.sendVideo('camera')
        void this.sendVideo('screen')
        this.wish()
        this.onChange()
      })
      .catch(() => events.ended())
  }

  private replaceServerMic() {
    const server = this.server
    if (!server) return
    const mic = this.inputs?.relayMic()
    if (!mic) return
    server.mic = mic
    if (server.up) this.publishMic(server)
  }

  private publishMic(server: ServerLink) {
    const mic = server.mic
    const failed = () => {
      if (server !== this.server || mic !== server.mic) return
      this.serverFailed()
    }
    if (server.link.microphone) void server.link.microphone(mic).catch(failed)
    else failed()
  }

  private serverFailed() {
    this.hold.failed(time().elapsed())
    this.dropServer()
    // A quiet room may not get another roster update to schedule the retry.
    this.route()
  }

  // Leaves the media server; every peer gets and sends its microphone over the mesh again.
  private dropServer(resume = true) {
    const server = this.server
    if (!server) return
    this.server = null
    server.link.leave()
    this.inputs?.releaseRelay()
    if (!resume) return
    for (const user of server.members.keys()) this.reroute(user)
    this.onChange()
  }

  // Puts `user`'s microphone, camera and screen where they go now: through the server while
  // both are on it, else over the mesh link.
  private reroute(user: string) {
    const peer = this.peers.get(user)
    if (!peer) return
    const mic = peer.slots.mic
    void peer.steps
      .run(async () => {
        if (!this.current(user, peer)) return
        if (mic) await setOutputTrack(peer.pc, mic.sender, this.trackFor('mic', peer))
        await this.placeVideo(peer)
        await this.placeScreen(peer)
      })
      .catch(this.failed(user, peer, 'rtc route'))
    this.hear(user, peer)
    this.onChange()
  }

  // Whether `peer` gets our media through the server.
  private viaServer(peer: Peer) {
    return this.server?.up === true && this.server.members.has(peer.user)
  }

  // A copy of our camera or screen to the server, while we are on it. A screen goes within the
  // budget of this device's share setting, as on a link.
  private async sendVideo(source: VideoSource) {
    const server = this.server
    if (!server?.up) return
    if (source === 'screen') {
      const audio = this.screen?.audio?.clone() ?? null
      void server.link.send('screen_audio', audio).catch(() => {})
    }
    const track = source === 'camera' ? this.videoTrack : (this.screen?.video ?? null)
    const copy = track?.clone() ?? null
    if (source === 'camera' || !track || !copy) {
      await server.link.send(source, copy).catch(() => {})
      return
    }
    const target = this.shareFrom.target()
    if ('contentHint' in copy) copy.contentHint = track.contentHint
    await server.link.send(source, copy, sender => tuneScreen(sender, target)).catch(() => {})
  }

  // The cameras `view` draws now, each at most at a quality (null: it closed). The media server
  // sends only the video some view draws, of what we watch.
  show(view: symbol, cameras: ReadonlyMap<string, Quality> | null) {
    if (cameras) this.views.set(view, cameras)
    else this.views.delete(view)
    this.wish()
  }

  // Which video we want from the server: the cameras drawn that we watch, each at the best
  // quality a view draws it at, and the screens we watch while a view is open.
  private wish() {
    const server = this.server
    if (!server?.up) return
    const cameras = new Map<string, Quality>()
    const screens = new Set<string>()
    for (const [user, peer] of this.peers) {
      const q = bestQuality([...this.views.values()].map(v => v.get(user)))
      if (q !== null && peer.watch.viewing('camera')) cameras.set(user, q)
      if (this.views.size > 0 && peer.watch.viewing('screen')) screens.add(user)
    }
    server.link.show({ cameras, screens })
  }

  peer(user: string): PeerView | undefined {
    const p = this.peers.get(user)
    if (!p) return undefined
    const { stream, screen, muted, camOn, screenOn, shareId } = p
    return { stream, screen, muted, camOn, screenOn, shareId, picture: p.picture.of(shareId) }
  }

  watchControl(user: string, source: WatchSource) {
    const peer = this.peers.get(user)
    if (!peer || peer.remoteSid === undefined) return null
    return peer.watch.control(source, watch => {
      if (!this.current(user, peer)) return
      this.hear(user, peer)
      peer.send({ watch })
      this.follow(peer)
      this.wish()
      this.onChange()
    })
  }

  // Everything to play: each peer's mic and, while they share, the audio of
  // their screen.
  remoteStreams(): [string, MediaStream][] {
    return [...this.peers].flatMap(([user, p]): [string, MediaStream][] => [
      ...(p.stream ? [[user, p.stream] as [string, MediaStream]] : []),
      ...(p.screen && p.watch.viewing('screen')
        ? [[`${user}:screen`, p.screen] as [string, MediaStream]]
        : []),
    ])
  }

  quality(): LinkQuality {
    return linkQuality([...this.peers.values()].map(p => p.pc.connectionState))
  }

  // The stats of every connection the call holds now: each person's by their name, and the
  // media server's under ''. A connection that fails to answer is left out.
  stats() {
    const sources: ReportSource[] = []
    const server = this.server
    if (server?.up && server.link.stats) {
      sources.push({
        name: '',
        connection: server.link,
        read: async () => server.link.stats?.() ?? null,
        current: () => this.server === server,
      })
    }
    for (const [user, peer] of this.peers) {
      const { pc } = peer
      if (pc.connectionState !== 'connected') continue
      sources.push({
        name: user,
        connection: pc,
        read: async () => (await pc.getStats()).values(),
        current: () => this.current(user, peer) && pc.connectionState === 'connected',
      })
    }
    return this.reports.sample(sources)
  }

  setMuted(muted: boolean) {
    this.muted = muted
    this.inputs?.setMuted(muted)
    for (const peer of this.peers.values()) peer.send({ muted })
    this.onChange()
  }

  setMediaChoices({ cameraAllowed: camera, screenAllowed: screen }: MediaSelection) {
    if (!this.choices.set(camera, screen)) return
    if (!camera && this.videoTrack) void this.setVideo(null)
    if (!screen && this.screen) void this.setScreen(null)
    for (const [user, peer] of this.peers) {
      this.status(peer, {})
      this.hear(user, peer)
    }
    for (const [user, status] of this.early) {
      this.early.set(user, {
        ...status,
        cam: this.choices.receives('cam', status.legacy) && status.cam,
        screen: screen && status.screen,
      })
    }
    this.onChange()
  }

  get cameraPreview() {
    return this.choices.preview
  }

  async camera(on: boolean): Promise<boolean> {
    if (!on) {
      this.choices.camera.cancel()
      if (this.videoTrack) await this.setVideo(null)
      return false
    }
    if (!this.target) return false
    if (this.videoTrack) return true
    await pickCamera(this.choices, this.inputs?.devices, track => this.setVideo(track))
    return this.videoTrack !== null
  }

  async share(on: boolean) {
    if (!on) {
      this.choices.screen.cancel()
      if (this.screen) await this.setScreen(null)
      return
    }
    if (!this.target || this.screen) return
    await this.choices.screen.pick(
      () => this.capture(),
      capture => this.setScreen(capture),
      stopScreen
    )
  }

  // Asks for something else to share and puts it in place of the running share. The people
  // watching keep watching; a closed picker leaves the share as it is.
  async changeShare() {
    if (!this.target || !this.screen) return
    await this.choices.screen.pick(
      () => this.capture(),
      async capture => {
        if (this.screen) await this.setScreen(capture, true)
        else stopScreen(capture)
      },
      stopScreen
    )
  }

  private capture() {
    return captureScreen(this.shareFrom.target(), this.shareFrom.audio(), this.shareFrom.from())
  }

  // A running share takes the picture and budget this device's share setting names now.
  private retune() {
    const capture = this.screen
    if (!capture) return
    const target = this.shareFrom.target()
    void retuneCapture(capture, target).then(() => {
      if (this.screen === capture) void this.sendVideo('screen')
    })
    void this.each('rtc share', peer =>
      peer.steps.run(async () => {
        const sender = peer.slots.screen?.sender
        if (sender?.track) await tuneScreen(sender, this.screenBudget(peer))
      })
    )
  }

  // Camera and screen each have their own slot, negotiated up front, so
  // toggling only swaps the track and tells the peers.
  private async setVideo(track: MediaStreamTrack | null) {
    const old = this.videoTrack
    if (old) {
      old.stop()
      this.local?.removeTrack(old)
    }
    this.videoTrack = track
    this.cameraId = track ? (this.cameraId ?? captureId()) : null
    if (track) {
      this.local?.addTrack(track)
      track.onended = () => {
        if (this.videoTrack !== track) return
        this.choices.camera.cancel()
        this.inputs?.devices?.problem(
          'videoinput',
          'Camera disconnected. Choose a camera to try again.'
        )
        void this.setVideo(null)
      }
    }
    await this.updateVideo('camera')
  }

  // Runs a step on every peer on its own, so one peer failing (its pc closed
  // midway, say) doesn't keep the others from getting the change.
  private async each(what: string, step: (peer: Peer) => Promise<void>) {
    await Promise.all(
      [...this.peers].map(([user, peer]) => step(peer).catch(this.failed(user, peer, what)))
    )
  }

  // `keep`: the capture takes the place of the running one, as the same share.
  private async setScreen(capture: ScreenCapture | null, keep = false) {
    const old = this.screen
    if (old && old !== capture) stopScreen(old)
    this.screen = capture
    this.screenStream = capture ? new MediaStream([capture.video]) : null
    this.shareId = capture ? ((keep ? this.shareId : null) ?? captureId()) : null
    if (!capture) for (const peer of this.peers.values()) peer.turn.end()
    if (capture)
      capture.video.onended = () => {
        if (this.screen === capture) void this.setScreen(null)
      }
    await this.updateVideo('screen')
  }

  // Publish the change immediately on every leg. A blocked peer must never
  // keep the relay's old capture alive or hold back another peer's status.
  private async updateVideo(source: VideoSource) {
    const relay = this.sendVideo(source)
    const camera = source === 'camera'
    const mesh = this.each(camera ? 'rtc camera' : 'rtc share', peer =>
      peer.steps.run(() => (camera ? this.placeVideo(peer) : this.placeScreen(peer)))
    )
    const status = this.mediaStatus()
    for (const peer of this.peers.values()) peer.send(status)
    this.onChange()
    await Promise.all([relay, mesh])
  }

  private async placeScreen(peer: Peer) {
    await Promise.all(
      (['screen', 'screenAudio'] as const).map(async slot => {
        const t = peer.slots[slot]
        if (t) await setOutputTrack(peer.pc, t.sender, this.trackFor(slot, peer))
      })
    )
    const screen = peer.slots.screen
    if (screen?.sender.track) await tuneScreen(screen.sender, this.screenBudget(peer))
  }

  private mediaStatus() {
    return {
      cam: this.videoTrack !== null,
      screen: this.screen !== null,
      sources: { camera: this.cameraId, screen: this.shareId },
    }
  }

  private async placeVideo(peer: Peer) {
    const track = this.trackFor('cam', peer)
    const slot = peer.slots.cam
    if (slot) {
      await setOutputTrack(peer.pc, slot.sender, track)
      return
    }
    // A legacy peer negotiated without a camera slot: add one, which
    // renegotiates once.
    if (!track || !this.local || !peer.negotiated) return
    const sender = peer.pc.addTrack(track, this.local)
    peer.slots.cam = peer.pc.getTransceivers().find(t => t.sender === sender)
  }

  // The microphone follows the call. Each other track needs this viewer's
  // request for this capture, including the audio belonging to a shared screen.
  private trackFor(slot: Slot, peer: Peer): MediaStreamTrack | null {
    if (this.withheld.has(peer.user)) return null
    if (slot === 'mic')
      return this.viaServer(peer) ? null : (this.local?.getAudioTracks()[0] ?? null)
    const relayed =
      this.viaServer(peer) &&
      (slot !== 'screenAudio' || this.server?.members.get(peer.user)?.selected)
    if (slot === 'cam')
      return !relayed && peer.watch.sends('camera', this.cameraId) ? this.videoTrack : null
    if (!relayed && peer.watch.sends('screen', this.shareId))
      return (slot === 'screenAudio' ? this.screen?.audio : this.screen?.video) ?? null
    // A still picture for someone who is not watching: the picture for a moment, never the audio.
    return slot === 'screen' && peer.turn.sending ? (this.screen?.video ?? null) : null
  }

  // What the screen sender of `peer` spends: the share's own budget for someone watching it, a
  // still picture's otherwise.
  private screenBudget(peer: Peer): SendBudget {
    if (peer.watch.sends('screen', this.shareId)) return this.shareFrom.target()
    const video = this.screen?.video
    return previewBudget(
      typeof video?.getSettings === 'function' ? video.getSettings().height : undefined
    )
  }

  // Someone who is not watching our share asked for a still picture of it.
  private sendPreview(user: string, peer: Peer, share: string) {
    if (share !== this.shareId || !this.screen || !this.shareFrom.preview()) return
    if (peer.watch.sends('screen', share)) return
    const place = () =>
      void peer.steps
        .run(async () => {
          if (this.current(user, peer)) await this.placeScreen(peer)
        })
        .catch(this.failed(user, peer, 'rtc preview'))
    if (peer.turn.start(place)) place()
  }

  // The receiver of one of the peer's slots.
  private incoming(peer: Peer, slot: Slot): RTCRtpReceiver | null {
    const all = peer.pc.getTransceivers()
    const at = slotLayout(
      all.map(t => t.receiver.track.kind),
      peer.remoteSid === null
    )
    const i = at[slot]
    return i === undefined ? null : (all[i]?.receiver ?? null)
  }

  // Keeps a still picture of the peer's share while it runs and we are not watching it.
  private follow(peer: Peer) {
    const share = peer.screenOn && !peer.watch.viewing('screen') ? peer.shareId : null
    peer.picture.follow(share, {
      ask: preview => peer.send({ preview }),
      receiver: () =>
        peer.pc.connectionState === 'connected' ? this.incoming(peer, 'screen') : null,
      changed: () => this.onChange(),
      grab: this.grabFrame,
    })
  }

  private signal(to: string, payload: RtcPayload, target: RtcTarget) {
    if (target !== this.target) return
    this.signaler.send(to, target, payload)
  }

  // A peer is current while it is the one registered for its user in the
  // session it was created for; closed or replaced peers must stay silent.
  private current(user: string, peer: Peer): boolean {
    return this.peers.get(user) === peer && peer.target === this.target
  }

  private failed(user: string, peer: Peer, what: string) {
    return (e: unknown) => {
      if (this.current(user, peer)) logError('rtc step', label(what), cause(e))
    }
  }

  private stopTimers(peer: Peer) {
    peer.watchdog?.()
    peer.grace?.()
    peer.watchdog = null
    peer.grace = null
  }

  private close(peer: Peer) {
    peer.hello?.()
    peer.hello = null
    for (const stop of peer.guards) stop()
    peer.guards.clear()
    for (const spare of peer.pool.splice(0)) spare.release?.()
    this.stopTimers(peer)
    peer.turn.end()
    peer.picture.clear()
    peer.pc.onicecandidate = null
    peer.pc.onnegotiationneeded = null
    peer.pc.onconnectionstatechange = null
    peer.pc.ontrack = null
    peer.pc.close()
  }

  // Closes a peer and remembers its remote session, so signals still in
  // flight from it are dropped instead of reviving a connection.
  private retire(user: string, peer: Peer) {
    if (typeof peer.remoteSid === 'string') {
      const old = this.retired.get(user) ?? new Set<string>()
      old.add(peer.remoteSid)
      if (old.size > RETIRED_PER_PEER) old.delete(old.values().next().value!)
      this.retired.delete(user)
      if (this.retired.size >= VOICE_USER_LIMIT_MAX)
        this.retired.delete(this.retired.keys().next().value!)
      this.retired.set(user, old)
    }
    this.detector.unwatch(user)
    this.close(peer)
    if (this.peers.get(user) === peer) this.peers.delete(user)
  }

  private connect(user: string, target: RtcTarget): Peer {
    const pc = new RTCPeerConnection(this.ice(user))
    const peer: Peer = {
      user,
      pc,
      target,
      polite: (this.me ?? '') < user,
      remoteSid: undefined,
      makingOffer: false,
      ignoreOffer: false,
      negotiated: false,
      offeredAt: 0,
      steps: new NegotiationSteps(),
      candidates: new CandidateQueue(),
      slots: {},
      send: () => {},
      watchdog: null,
      grace: null,
      stream: null,
      screen: null,
      muted: this.heardMuted(user),
      told: false,
      camOn: false,
      screenOn: false,
      shareId: null,
      watch: new MediaWatch(),
      turn: new PreviewTurn(),
      picture: new PreviewPicture(),
      speaking: false,
      keyed: this.keyedEarly.delete(user) ? true : null,
      hello: null,
      helloSent: false,
      pool: [],
      guards: new Set(),
    }
    peer.send = payload => {
      if (!this.current(user, peer)) return
      const rsid = typeof peer.remoteSid === 'string' ? { rsid: peer.remoteSid } : {}
      this.signal(user, { ...payload, sid: this.sid, ...rsid }, target)
    }
    // The impolite side makes the first offer with every slot in it, so
    // turning the camera or a screen share on and off later never
    // renegotiates. The polite side takes the slots over from that offer. A call sealing with its
    // own keys first waits to hear whether the other side sends one.
    if (!peer.polite && !this.sealsOwn()) this.addSlots(peer)
    pc.onicecandidate = e => {
      if (e.candidate) peer.send({ candidate: e.candidate.toJSON() })
    }
    // Offers run on the peer's serial queue, so a remote description is
    // never applied while our own setLocalDescription(offer) is in flight.
    pc.onnegotiationneeded = () => {
      void peer.steps
        .run(async () => {
          if (!this.current(user, peer) || pc.signalingState !== 'stable') return
          if (!mayOffer(peer.polite, peer.negotiated)) return
          await this.offer(peer)
        })
        .catch(this.failed(user, peer, 'rtc offer'))
    }
    pc.onconnectionstatechange = () => {
      this.watch(user, peer)
      this.onChange()
    }
    pc.ontrack = e => {
      if (this.sealedTo(peer) && peer.polite) {
        const all = pc.getTransceivers()
        const at = slotLayout(
          all.map(t => t.receiver.track.kind),
          peer.remoteSid === null
        )
        const slot = SLOTS.find(s => all[at[s] ?? -1] === e.transceiver)
        if (slot) this.guard(peer, slot, e.transceiver)
      }
      this.hear(user, peer)
      this.onChange()
    }
    this.peers.set(user, peer)
    this.arm(user, peer)
    const early = this.early.get(user)
    if (early) {
      this.early.delete(user)
      this.status(peer, early, early.legacy)
    }
    this.sayHello(peer)
    if (this.muted || this.videoTrack || this.screen)
      peer.send({
        muted: this.muted,
        ...this.mediaStatus(),
      })
    return peer
  }

  // The impolite side's slots, each sealed when the link is.
  private addSlots(peer: Peer) {
    const local = this.local
    for (const slot of SLOTS) {
      const streams = local && slot !== 'screenAudio' ? [local] : []
      const share = slot === 'screen' ? this.shareFrom.target() : null
      const sendEncodings = share
        ? [{ maxBitrate: share.bitrate, maxFramerate: share.fps }]
        : undefined
      const t = peer.pc.addTransceiver(this.trackFor(slot, peer) ?? SLOT_KIND[slot], {
        direction: 'sendrecv',
        streams,
        ...(sendEncodings ? { sendEncodings } : {}),
      })
      peer.slots[slot] = t
      this.guard(peer, slot, t)
    }
  }

  // A new link waits for the roster's rotation before disclosing a key. Start
  // the legacy-peer timeout only when the other side can answer our hello.
  private sayHello(peer: Peer) {
    if (!this.auto || !this.sealsOwn() || peer.helloSent || this.rotating) return
    this.sharedKey = true
    peer.helloSent = true
    peer.send({ fk: keyOut(this.auto.own()) })
    if (peer.polite) return
    if (peer.keyed === true) this.slotsWhenKeyed(peer)
    else if (peer.keyed === null)
      peer.hello = time().after(HELLO_WAIT_MS, () => {
        peer.hello = null
        this.keyedNow(peer, false)
      })
  }

  // The first key or description decides how the link sends media. The side
  // that offers waits until both it and the other side have sent a key.
  private keyedNow(peer: Peer, keyed: boolean) {
    if (peer.keyed !== null) return
    peer.keyed = keyed
    peer.hello?.()
    peer.hello = null
    if (!peer.polite && !Object.keys(peer.slots).length) {
      if (this.sealsOwn() && keyed) {
        if (peer.helloSent) this.slotsWhenKeyed(peer)
      } else if (this.current(peer.user, peer)) this.addSlots(peer)
    }
    this.route()
  }

  // The side that offers makes a sealed link's slots once their sender keys are ready.
  private slotsWhenKeyed(peer: Peer) {
    void this.takeKeys(peer)
      .then(ok => {
        if (ok && this.current(peer.user, peer) && !Object.keys(peer.slots).length)
          this.addSlots(peer)
      })
      .catch(this.failed(peer.user, peer, 'rtc keys'))
  }

  // Sender keys for every slot of a link sealed with the call's own keys.
  private async takeKeys(peer: Peer): Promise<boolean> {
    const auto = this.auto
    if (!auto || !this.sealsOwn() || peer.pool.length >= SLOTS.length) return true
    while (this.rotating) if (!(await this.rotating)) return false
    if (this.auto !== auto || !this.current(peer.user, peer)) return false
    const pool = await auto.take(SLOTS.length - peer.pool.length)
    if (this.auto !== auto || !this.current(peer.user, peer)) {
      for (const spare of pool) spare.release?.()
      return false
    }
    peer.pool.push(...pool)
    return true
  }

  // Combine roster changes while a rotation runs. No new member gets the old
  // secret and no intermediate secret goes to an audience that already changed.
  private rekey() {
    const auto = this.auto
    if (!auto || !this.sealsOwn()) return
    if (this.rotating) {
      this.rotateAgain = true
      return
    }
    const rotate = async () => {
      while (this.auto === auto && this.sealsOwn()) {
        this.rotateAgain = false
        try {
          await auto.rotate()
          if (!this.rotateAgain) break
        } catch {
          if (this.auto !== auto || !this.sealsOwn()) break
          // Keep the pending negotiation behind this same promise. A failed
          // attempt must neither strand a waiting offer nor publish the old key.
          await new Promise<void>(done => {
            const cancel = time().after(ROTATE_RETRY_MS, done)
            this.rotationRetry = () => {
              cancel()
              done()
            }
            this.dropServer()
          })
        }
      }
      if (this.auto !== auto) return false
      this.rotationRetry = null
      this.rotating = null
      if (!this.sealsOwn()) return false
      const fk = keyOut(auto.own())
      for (const peer of this.peers.values()) {
        if (!peer.helloSent) this.sayHello(peer)
        else if (peer.keyed !== false) peer.send({ fk })
      }
      this.route()
      return true
    }
    this.rotating = rotate()
  }

  private async offer(peer: Peer, iceRestart = false) {
    const { pc } = peer
    peer.makingOffer = true
    try {
      if (iceRestart) await pc.setLocalDescription(await pc.createOffer({ iceRestart }))
      else await pc.setLocalDescription()
      peer.offeredAt = time().now()
      const desc = pc.localDescription
      if (desc?.type === 'offer') peer.send({ description: desc })
    } finally {
      peer.makingOffer = false
    }
  }

  // Starts (or restarts) the timer that recovers a peer that doesn't connect.
  private arm(user: string, peer: Peer) {
    peer.watchdog?.()
    peer.watchdog = time().after(this.connectTimeoutMs, () => {
      peer.watchdog = null
      this.recover(user, peer)
    })
  }

  private watch(user: string, peer: Peer) {
    const state = peer.pc.connectionState
    if (state === 'connected' || state === 'closed') this.stopTimers(peer)
    else if ((state === 'failed' || state === 'disconnected') && !peer.grace) {
      peer.grace = time().after(this.graceMs, () => {
        peer.grace = null
        this.recover(user, peer)
      })
    }
  }

  // The impolite side re-offers with an ICE restart. The polite side asks it to, so it never makes
  // an offer that can collide. Exception: a legacy peer does not know the request, so the polite
  // side restarts it, but only on a negotiated connection.
  private recover(user: string, peer: Peer) {
    if (!this.current(user, peer) || peer.pc.connectionState === 'connected') return
    if (!peer.polite || (peer.remoteSid === null && peer.negotiated)) this.restart(user, peer)
    else peer.send({ restart: true })
    this.arm(user, peer)
  }

  private restart(user: string, peer: Peer) {
    // The watchdog and a remote restart request can both beat the key
    // exchange. Only the first real set of slots should trigger an offer.
    if (!peer.negotiated && !Object.keys(peer.slots).length) return
    peer.offeredAt = time().now()
    this.arm(user, peer)
    void peer.steps
      .run(async () => {
        const state = peer.pc.signalingState
        if (!this.current(user, peer)) return
        if (state !== 'stable' && state !== 'have-local-offer') return
        await this.offer(peer, true)
      })
      .catch(this.failed(user, peer, 'rtc restart'))
  }

  // Maps the remote side's slots onto the streams we show and play: its mic
  // and camera, and its screen with the screen's audio.
  private hear(user: string, peer: Peer) {
    const all = peer.pc.getTransceivers()
    const at = slotLayout(
      all.map(t => t.receiver.track.kind),
      peer.remoteSid === null
    )
    const pick = (slot: Slot) => {
      const i = at[slot]
      return this.choices.track(
        slot,
        i === undefined ? null : (all[i]?.receiver.track ?? null),
        peer.remoteSid == null,
        slot === 'mic' || peer.watch.viewing(slot === 'cam' ? 'camera' : 'screen')
      )
    }
    const member = this.server?.up ? this.server.members.get(user) : undefined
    const relayed = member?.tracks
    const mic = member ? (relayed?.audio ?? null) : pick('mic')
    const via = (slot: 'cam' | 'screen' | 'screenAudio', t: MediaStreamTrack | undefined) =>
      t
        ? this.choices.track(
            slot,
            t,
            peer.remoteSid == null,
            peer.watch.viewing(slot === 'cam' ? 'camera' : 'screen')
          )
        : member?.selected
          ? null
          : pick(slot)
    peer.stream = syncStream(peer.stream, [mic, via('cam', relayed?.camera)])
    peer.screen = syncStream(peer.screen, [
      via('screen', relayed?.screen),
      via('screenAudio', relayed?.screen_audio),
    ])
    this.detector.watch(user, peer.stream)
  }

  // The polite side takes over the slots of the offer it is about to answer,
  // and puts our tracks on them.
  private async adopt(peer: Peer) {
    const { pc } = peer
    const all = pc.getTransceivers()
    const fresh: RTCRtpTransceiver[] = []
    if (peer.polite) {
      const at = slotLayout(
        all.map(t => t.receiver.track.kind),
        peer.remoteSid === null
      )
      for (const slot of SLOTS) {
        const i = at[slot]
        const t = i === undefined ? undefined : all[i]
        if (!t || peer.slots[slot] || Object.values(peer.slots).includes(t)) continue
        peer.slots[slot] = t
        fresh.push(t)
      }
    }
    for (const slot of SLOTS) {
      const t = peer.slots[slot]
      if (!t) continue
      this.guard(peer, slot, t)
      // A sealed link never puts media on a sender without its frame transform.
      if (this.sealedTo(peer) && !this.protectedLinks.has(t)) continue
      if (fresh.includes(t)) {
        t.direction = 'sendrecv'
        if (this.local && slot !== 'screenAudio') t.sender.setStreams?.(this.local)
      }
      const track = this.trackFor(slot, peer)
      await setOutputTrack(pc, t.sender, track)
    }
    if (peer.slots.screen?.sender.track)
      await tuneScreen(peer.slots.screen.sender, this.screenBudget(peer))
    await this.placeVideo(peer)
  }

  private status(peer: Peer, status: MediaStatus, legacy = peer.remoteSid == null) {
    const { muted, cam, screen } = mergeStatus(
      { muted: peer.muted, cam: peer.camOn, screen: peer.screenOn },
      status
    )
    const screenOn = screen === true && this.choices.screen.allowed
    if (status.muted !== undefined) peer.told = true
    peer.muted = muted ?? false
    peer.camOn = cam === true && this.choices.receives('cam', legacy)
    peer.screenOn = screenOn
    const watch = peer.watch.offer(peer.camOn, screenOn, status.sources)
    if (watch) {
      peer.send({ watch })
      this.wish()
    }
    peer.shareId = peer.watch.available.screen
    this.follow(peer)
  }

  // `scope` is the channel or call of the signal. Signals for other sessions (in flight across a
  // switch) are dropped. So are signals for an earlier session of ours or of theirs.
  async onSignal(from: string, raw: RtcPayload, scope: SignalScope) {
    const { target } = this
    if (!target || !sameScope(target, scope) || from === this.me) return
    const payload = readPayload(raw)
    if (!payload) return
    const { description, candidate, restart, sid, rsid, fk } = payload
    const status = statusOf(payload)
    if (rsid !== undefined && rsid !== this.sid) return
    const retired = sid !== undefined && (this.retired.get(from)?.has(sid) ?? false)
    const negotiating = description !== undefined || candidate !== undefined
    let peer = this.peers.get(from)
    const action = sidAction(peer?.remoteSid, sid, retired)
    if (action === 'drop') return
    if (!peer && this.peers.size >= VOICE_USER_LIMIT_MAX) return
    if (fk && !peer && !this.keyedEarly.has(from) && this.keyedEarly.size >= VOICE_USER_LIMIT_MAX)
      return
    // A fresh remote session has no use for its predecessor's grace keys.
    // Remove those before importing a key carried by the replacement signal.
    if (action === 'replace') this.auto?.drop(from)
    if (fk) this.auto?.add(from, fk.id, fromBase64Url(fk.k))
    if (!peer) {
      // A key alone can arrive before the roster. Keep the capability, but
      // disclose nothing until there is a live link for this user.
      if (fk && !negotiating) this.keyedEarly.add(from)
      // Only negotiation creates a peer; a status update from someone we
      // don't have a peer for yet is kept until we do.
      if (!negotiating) {
        if (status && (this.early.has(from) || this.early.size < VOICE_USER_LIMIT_MAX)) {
          const next = mergeStatus(this.early.get(from) ?? {}, status)
          const legacy = sid === undefined
          this.early.set(from, {
            ...next,
            legacy,
            cam: this.choices.receives('cam', legacy) && next.cam,
            screen: this.choices.screen.allowed && next.screen,
          })
        }
        return
      }
      if (this.sharedKey) this.rekey()
      peer = this.connect(from, target)
    }
    if (action === 'replace') {
      this.retire(from, peer)
      if (this.sharedKey) this.rekey()
      peer = this.connect(from, target)
    }
    const known = peer.remoteSid !== undefined
    peer.remoteSid = sid ?? null
    // A key says the other side seals; an offer or answer without one, that it doesn't. Either is
    // settled before the description is applied.
    if (fk) {
      this.keyedNow(peer, true)
      this.sayHello(peer)
    } else if (description) this.keyedNow(peer, false)
    if (status || !known) {
      this.status(peer, status ?? {})
      this.hear(from, peer)
      this.onChange()
    }
    const watch = payload.watch
    if (
      sid !== undefined &&
      rsid === this.sid &&
      watch &&
      peer.watch.accept(watch, this.mediaStatus().sources)
    ) {
      const p = peer
      p.turn.reset()
      await p.steps
        .applyWatch(async () => {
          if (!this.current(from, p)) return
          await Promise.all([this.placeVideo(p), this.placeScreen(p)])
        })
        .catch(this.failed(from, p, 'rtc watch'))
    }
    if (payload.preview && sid !== undefined && rsid === this.sid)
      this.sendPreview(from, peer, payload.preview)
    if (restart && !peer.polite && time().now() - peer.offeredAt > this.restartDebounceMs)
      this.restart(from, peer)
    if (!negotiating) return
    const p = peer
    await p.steps
      .receive(description ? 'description' : 'candidate', async () => {
        if (!this.current(from, p)) return
        const { pc } = p
        if (description) {
          const action = descriptionAction(description.type, {
            polite: p.polite,
            makingOffer: p.makingOffer,
            negotiated: p.negotiated,
            signalingState: pc.signalingState,
          })
          if (description.type === 'offer') p.ignoreOffer = action === 'ignore'
          if (action !== 'apply') return
          // A sealed link's slots open with keys ready for them.
          const fresh = p.polite && this.sealedTo(p) && !Object.keys(p.slots).length
          if (fresh && !(await this.takeKeys(p))) return
          if (!this.current(from, p)) return
          await pc.setRemoteDescription(description)
          if (!this.current(from, p)) return
          p.negotiated = true
          for (const held of p.candidates.drain()) await this.addCandidate(p, held)
          if (description.type === 'offer') {
            await this.adopt(p)
            await pc.setLocalDescription()
            const desc = pc.localDescription
            if (desc?.type === 'answer') p.send({ description: desc })
          }
          if (this.current(from, p)) {
            this.hear(from, p)
            this.onChange()
          }
        } else if (candidate) {
          const verdict = p.candidates.accept(candidate, {
            hasRemote: pc.remoteDescription !== null,
            ignoring: p.ignoreOffer,
          })
          if (verdict === 'add') await this.addCandidate(p, candidate)
        }
      })
      .catch(this.failed(from, p, 'rtc signal'))
  }

  private async addCandidate(peer: Peer, candidate: RTCIceCandidateInit) {
    try {
      await peer.pc.addIceCandidate(candidate)
    } catch (e) {
      if (!peer.ignoreOffer && peer.pc.signalingState !== 'closed') logError('rtc ice', cause(e))
    }
  }
}

export const createRtc = (
  conn: InstanceConnection,
  ice: IceCache,
  gate: MicGateView,
  mic: MicSource,
  screen: ShareSource,
  sfu?: SfuPlan
) =>
  new RtcManager({
    signaler: wsSignaler(msg => conn.ws.sendVoice(msg)),
    ice: () => ice.config(),
    gate,
    mic,
    screen,
    sfu,
  })
