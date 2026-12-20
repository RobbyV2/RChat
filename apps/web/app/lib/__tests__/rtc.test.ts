import { afterEach, beforeEach, describe, expect, jest, test } from 'bun:test'
import {
  HELLO_WAIT_MS,
  JoinAborted,
  RtcManager,
  type CallLinks,
  type LinkKeys,
  type SfuPlan,
} from '../rtc'
import { P2pFrameKeys } from '../sfu/p2p_keys'
import { endFrameWorker } from '../sfu/e2ee'
import type { SfuEvents } from '../sfu/client'
import { HOLD_MS, RETRY_MS } from '../sfu/switch'
import type { RtcPayload, VoiceMsg } from '../types'
import { advance, drain } from './fixtures'
import { MicGate, OPEN_GATE, type MicGateView } from '../mic_gate'
import { RAW_MIC, type MicSource } from '../mic'
import { VoiceDevices } from '../voice_devices'
import { PLAIN_SHARE, type ShareSource } from '../screen'
import { PREVIEW } from '../share_preview'
import {
  DEFAULT_SHARE_CAPS,
  DEFAULT_SHARE_OPTIONS,
  shareTarget,
  type ShareOptions,
} from '../screen_options'
import { ManualTime } from '../clock'
import { DEFAULT_VOICE_INPUT } from '../voice_input'

let ids = 0

class FakeTrack extends EventTarget {
  id = `t${++ids}`
  enabled = true
  contentHint = ''
  stopped = false
  onended: (() => void) | null = null
  constructor(public kind: 'audio' | 'video') {
    super()
  }
  stop() {
    this.stopped = true
  }
  clone() {
    return new FakeTrack(this.kind)
  }
  // A captured video reads as a tab, whose audio is always shared.
  getSettings() {
    return this.kind === 'video' ? { displaySurface: 'browser' } : {}
  }
}

class FakeStream {
  id = `s${++ids}`
  private tracks: FakeTrack[]
  constructor(tracks: FakeTrack[] = []) {
    this.tracks = [...tracks]
  }
  getTracks() {
    return [...this.tracks]
  }
  getAudioTracks() {
    return this.tracks.filter(t => t.kind === 'audio')
  }
  getVideoTracks() {
    return this.tracks.filter(t => t.kind === 'video')
  }
  addTrack(t: FakeTrack) {
    if (!this.tracks.includes(t)) this.tracks.push(t)
  }
  removeTrack(t: FakeTrack) {
    this.tracks = this.tracks.filter(x => x !== t)
  }
}

class FakeSender {
  streamId: string | null = null
  params: {
    encodings: { maxBitrate?: number; maxFramerate?: number; scaleResolutionDownBy?: number }[]
  } = { encodings: [{}] }
  constructor(public track: FakeTrack | null) {}
  async replaceTrack(track: FakeTrack | null) {
    this.track = track
  }
  getParameters() {
    return structuredClone(this.params)
  }
  async setParameters(next: FakeSender['params']) {
    this.params = structuredClone(next)
  }
  setStreams(...streams: FakeStream[]) {
    this.streamId = streams[0]?.id ?? null
  }
}

class FakeTransceiver {
  mid: string | null = null
  // has been negotiated with a sending direction (addTrack won't reuse it)
  sentOnce = false
  fired = false
  sender: FakeSender
  receiver: { track: FakeTrack }
  constructor(
    public kind: 'audio' | 'video',
    track: FakeTrack | null,
    public direction: RTCRtpTransceiverDirection,
    public byTrack: boolean
  ) {
    this.sender = new FakeSender(track)
    this.receiver = { track: new FakeTrack(kind) }
  }
}

interface Sdp {
  ufrag: string
  m: { mid: string; kind: 'audio' | 'video'; msid: string | null; send: boolean }[]
}

const sends = (d: RTCRtpTransceiverDirection) => d === 'sendrecv' || d === 'sendonly'

// Models what the negotiation code relies on: the signaling state machine
// (with implicit rollback of a pending offer, which is counted), transceiver
// association, negotiationneeded after changes while stable, a candidate
// after every setLocalDescription, and "connected" once both descriptions
// are set and a candidate for the current remote ICE credentials arrived.
// Track events carry the sender's stream (msid) like a browser's, and addTrack
// reuses a transceiver that never sent, so legacy clients can be modelled.
class FakePC {
  static all: FakePC[] = []
  signalingState: RTCSignalingState = 'stable'
  connectionState: RTCPeerConnectionState = 'new'
  localDescription: { type: RTCSdpType; sdp: string } | null = null
  remoteDescription: { type: RTCSdpType; sdp: string } | null = null
  onnegotiationneeded: (() => void) | null = null
  onicecandidate:
    ((e: { candidate: { toJSON: () => RTCIceCandidateInit } | null }) => void) | null = null
  ontrack: ((e: unknown) => void) | null = null
  onconnectionstatechange: (() => void) | null = null
  transceivers: FakeTransceiver[] = []
  rollbacks = 0
  offers = 0
  ufrag = `u${++ids}`
  private mids = 0
  private pendingMids: FakeTransceiver[] = []
  private heard = false

  constructor() {
    FakePC.all.push(this)
  }

  addTransceiver(
    trackOrKind: FakeTrack | 'audio' | 'video',
    init: { direction?: RTCRtpTransceiverDirection; streams?: FakeStream[] } = {}
  ) {
    const track = typeof trackOrKind === 'string' ? null : trackOrKind
    const kind = typeof trackOrKind === 'string' ? trackOrKind : trackOrKind.kind
    const t = new FakeTransceiver(kind, track, init.direction ?? 'sendrecv', false)
    t.sender.setStreams(...(init.streams ?? []))
    this.transceivers.push(t)
    this.needed()
    return t
  }

  addTrack(track: FakeTrack, stream?: FakeStream) {
    const reuse = this.transceivers.find(
      t => t.kind === track.kind && t.mid !== null && !t.sender.track && !t.sentOnce
    )
    const t = reuse ?? new FakeTransceiver(track.kind, track, 'sendrecv', true)
    if (reuse) {
      reuse.sender.track = track
      reuse.direction = reuse.direction === 'inactive' ? 'sendonly' : 'sendrecv'
      this.dirty = true
    } else this.transceivers.push(t)
    t.sender.setStreams(...(stream ? [stream] : []))
    this.needed()
    return t.sender
  }

  private dirty = false
  private remoteStreams = new Map<string, FakeStream>()

  getTransceivers() {
    return [...this.transceivers]
  }

  // What the connection reports about itself; a test sets it.
  report: unknown[] | null = [
    { id: 'P', type: 'candidate-pair', nominated: true, state: 'succeeded' },
  ]
  async getStats() {
    if (this.report === null) throw new Error('closed')
    return new Map(this.report.map((stat, i) => [String(i), stat]))
  }

  private needed() {
    setTimeout(() => {
      const unassociated = this.transceivers.some(t => t.mid === null)
      if (this.signalingState === 'stable' && (unassociated || this.dirty))
        this.onnegotiationneeded?.()
    }, 0)
  }

  private sdp(): string {
    const m = this.transceivers.map(t => {
      if (t.mid === null) {
        while (this.transceivers.some(x => x.mid === String(this.mids))) this.mids++
        t.mid = String(this.mids++)
        this.pendingMids.push(t)
      }
      return this.mline(t, t.mid)
    })
    return JSON.stringify({ ufrag: this.ufrag, m } satisfies Sdp)
  }

  async createOffer(opts: { iceRestart?: boolean } = {}) {
    if (opts.iceRestart) this.ufrag = `u${++ids}`
    return { type: 'offer' as const, sdp: this.peekSdp() }
  }

  private peekSdp() {
    const m = this.transceivers.map((t, i) => this.mline(t, t.mid ?? `n${i}`))
    return JSON.stringify({ ufrag: this.ufrag, m } satisfies Sdp)
  }

  private mline(t: FakeTransceiver, mid: string) {
    return { mid, kind: t.kind, msid: t.sender.streamId, send: sends(t.direction) }
  }

  private undoOffer() {
    for (const t of this.pendingMids) t.mid = null
    this.pendingMids = []
    this.rollbacks += 1
    this.signalingState = 'stable'
    this.localDescription = null
  }

  async setLocalDescription(desc?: { type: RTCSdpType; sdp?: string }) {
    await tick()
    if (this.signalingState === 'closed') throw new Error('closed')
    if (desc?.type === 'rollback') return this.undoOffer()
    const answering = this.signalingState === 'have-remote-offer'
    if (answering) {
      const offered = JSON.parse(this.remoteDescription?.sdp ?? '{"m":[]}') as Sdp
      const m = offered.m.flatMap(({ mid }) => {
        const t = this.transceivers.find(x => x.mid === mid)
        return t ? [this.mline(t, mid)] : []
      })
      this.localDescription = { type: 'answer', sdp: JSON.stringify({ ufrag: this.ufrag, m }) }
      this.signalingState = 'stable'
    } else {
      this.pendingMids = []
      this.localDescription = { type: 'offer', sdp: this.sdp() }
      this.signalingState = 'have-local-offer'
      this.offers += 1
    }
    const ufrag = this.ufrag
    setTimeout(() => {
      if (this.signalingState !== 'closed')
        this.onicecandidate?.({
          candidate: {
            toJSON: () => ({ candidate: 'host', sdpMid: '0', usernameFragment: ufrag }),
          },
        })
    }, 0)
    if (answering) this.settled()
  }

  async setRemoteDescription(desc: { type: RTCSdpType; sdp: string }) {
    await tick()
    if (this.signalingState === 'closed') throw new Error('closed')
    const sdp = JSON.parse(desc.sdp) as Sdp
    if (desc.type === 'offer') {
      if (this.signalingState === 'have-local-offer') this.undoOffer()
      if (this.signalingState !== 'stable') throw new Error(`offer in ${this.signalingState}`)
      for (const { mid, kind } of sdp.m) {
        if (this.transceivers.some(t => t.mid === mid)) continue
        const reuse = this.transceivers.find(t => t.mid === null && t.byTrack && t.kind === kind)
        if (reuse) reuse.mid = mid
        else {
          const t = new FakeTransceiver(kind, null, 'recvonly', false)
          t.mid = mid
          this.transceivers.push(t)
        }
      }
      this.signalingState = 'have-remote-offer'
      this.tracks(sdp)
    } else {
      if (this.signalingState !== 'have-local-offer') throw new Error('answer without offer')
      this.pendingMids = []
      this.signalingState = 'stable'
      this.tracks(sdp)
    }
    if (this.remoteDescription && JSON.parse(this.remoteDescription.sdp).ufrag !== sdp.ufrag)
      this.heard = false
    this.remoteDescription = desc
    if (desc.type === 'answer') this.settled()
  }

  private tracks(sdp: Sdp) {
    for (const { mid, msid, send } of sdp.m) {
      const t = this.transceivers.find(x => x.mid === mid)
      if (!t || !send || t.fired) continue
      t.fired = true
      let streams: FakeStream[] = []
      if (msid) {
        const stream = this.remoteStreams.get(msid) ?? new FakeStream()
        this.remoteStreams.set(msid, stream)
        stream.addTrack(t.receiver.track)
        streams = [stream]
      }
      this.ontrack?.({ track: t.receiver.track, streams, transceiver: t })
    }
  }

  private settled() {
    this.dirty = false
    for (const t of this.transceivers) if (sends(t.direction)) t.sentOnce = true
    this.check()
    this.needed()
  }

  async addIceCandidate(c: RTCIceCandidateInit) {
    await tick()
    if (!this.remoteDescription) throw new Error('no remote description')
    const remote = JSON.parse(this.remoteDescription.sdp) as Sdp
    if (c.usernameFragment !== remote.ufrag) throw new Error('unknown ufrag')
    this.heard = true
    this.check()
  }

  private check() {
    if (this.signalingState === 'stable' && this.remoteDescription && this.heard)
      this.setState('connected')
  }

  setState(state: RTCPeerConnectionState) {
    if (this.connectionState === state || this.connectionState === 'closed') return
    this.connectionState = state
    this.onconnectionstatechange?.()
  }

  close() {
    this.signalingState = 'closed'
    this.connectionState = 'closed'
  }
}

// Every test runs on fake timers. The fake connection yields through the real event loop and
// counts its calls, so `idle` returns once everything due now has run and the clock may move.
let inFlight = 0
let landed = 0
const tick = () => {
  inFlight += 1
  return new Promise<void>(r =>
    setImmediate(() => {
      inFlight -= 1
      landed += 1
      r()
    })
  )
}
const idle = async () => {
  for (let seen = -1; inFlight > 0 || seen !== landed;) {
    seen = landed
    await drain()
  }
}
const sleep = (ms: number) => advance(ms, () => false, idle)

interface Wire {
  from: string
  to: string
  channel_id: number | null
  dm_id: number | null
  payload: RtcPayload
}

let wire: Wire[] = []
let sent: Wire[] = []
let errors: unknown[][] = []
let tamper: (w: Wire) => Wire | null = w => w
const managers = new Map<string, RtcManager>()
const quiet = { onSpeak: () => {}, watch: () => {}, unwatch: () => {}, clear: () => {} }

const g = globalThis as Record<string, unknown>
const saved = {
  RTCPeerConnection: g.RTCPeerConnection,
  MediaStream: g.MediaStream,
  navigator: g.navigator,
}
const realError = console.error

function manager(
  name: string,
  opts: {
    connectTimeoutMs?: number
    graceMs?: number
    gate?: MicGateView
    mic?: MicSource
    sfu?: SfuPlan
    screen?: ShareSource
    grabFrame?: (receiver: RTCRtpReceiver, asked: () => void) => Promise<Blob | null>
  } = {}
) {
  const m = new RtcManager({
    sfu: opts.sfu,
    grabFrame: opts.grabFrame,
    ice: () => ({ iceServers: [] }),
    gate: opts.gate ?? OPEN_GATE,
    mic: opts.mic ?? RAW_MIC,
    screen: opts.screen ?? PLAIN_SHARE,
    detector: { ...quiet },
    connectTimeoutMs: opts.connectTimeoutMs ?? 60_000,
    graceMs: opts.graceMs ?? 60_000,
    restartDebounceMs: 10,
    send: (msg: VoiceMsg) => {
      if (msg.type !== 'rtc_signal') return true
      const w = {
        from: name,
        to: msg.to,
        channel_id: msg.channel_id,
        dm_id: msg.dm_id,
        payload: msg.payload,
      }
      sent.push(w)
      wire.push(w)
      return true
    },
  })
  m.cameraPreview.prompt.subscribe(prompt => prompt?.finish(true))
  managers.set(name, m)
  return m
}

async function pump() {
  while (wire.length) {
    const next = tamper(wire.shift() as Wire)
    if (!next) continue
    const to = managers.get(next.to)
    await to?.onSignal(next.from, next.payload, { channelId: next.channel_id, dmId: next.dm_id })
  }
}

// Hands every signal over as soon as it is sent, for `ms` of the fake clock, then once more
// for the timers the last delivery set.
const deliver = async () => {
  await idle()
  while (wire.length) {
    await pump()
    await idle()
  }
}
async function settle(ms = 30) {
  await advance(ms, () => false, deliver)
  await advance(0, () => false, deliver)
}

const pcOf = (m: RtcManager, user: string) =>
  (m as unknown as { peers: Map<string, { pc: FakePC }> }).peers.get(user)?.pc
const offersFrom = (name: string) =>
  sent.filter(w => w.from === name && w.payload.description?.type === 'offer')
const rollbacks = () => FakePC.all.reduce((n, pc) => n + pc.rollbacks, 0)

beforeEach(() => {
  jest.useFakeTimers()
  ids = 0
  wire = []
  sent = []
  errors = []
  tamper = w => w
  managers.clear()
  FakePC.all = []
  g.RTCPeerConnection = FakePC
  g.MediaStream = FakeStream
  g.navigator = {
    mediaDevices: {
      getUserMedia: async (c: { audio?: boolean; video?: boolean }) =>
        new FakeStream([new FakeTrack(c.video ? 'video' : 'audio')]),
      getDisplayMedia: async () => new FakeStream([new FakeTrack('video')]),
    },
  }
  console.error = (...args: unknown[]) => {
    errors.push(args)
  }
})

afterEach(() => {
  for (const m of managers.values()) m.leave()
  jest.clearAllTimers()
  jest.useRealTimers()
  g.RTCPeerConnection = saved.RTCPeerConnection
  g.MediaStream = saved.MediaStream
  g.navigator = saved.navigator
  console.error = realError
})

// alice < bob, so alice is the polite side.
async function room(opts: { alice?: number; bob?: number } = {}) {
  const alice = manager('alice', { connectTimeoutMs: opts.alice, graceMs: opts.alice })
  const bob = manager('bob', { connectTimeoutMs: opts.bob, graceMs: opts.bob })
  await alice.join('alice', { channelId: 5 })
  await bob.join('bob', { channelId: 5 })
  return { alice, bob }
}

const connected = (m: RtcManager, user: string) => pcOf(m, user)?.connectionState === 'connected'

describe('first negotiation', () => {
  test('two peers meeting at once: one offer, from the impolite side, and no rollback', async () => {
    const { alice, bob } = await room()
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    expect(rollbacks()).toBe(0)
    expect(offersFrom('bob')).toHaveLength(1)
    expect(offersFrom('alice')).toHaveLength(0)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(errors).toEqual([])
  })

  test('the first offer carries every slot, so camera toggles never renegotiate', async () => {
    const { alice, bob } = await room()
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    const sdp = JSON.parse(offersFrom('bob')[0].payload.description?.sdp ?? '{}') as Sdp
    expect(sdp.m.map(m => m.kind)).toEqual(['audio', 'audio', 'video', 'video'])
    await Promise.all([alice.camera(true), bob.camera(true)])
    await settle()
    await Promise.all([alice.camera(false), bob.camera(false)])
    await Promise.all([alice.camera(true), bob.share(true)])
    await settle()
    expect(offersFrom('bob')).toHaveLength(1)
    expect(offersFrom('alice')).toHaveLength(0)
    expect(rollbacks()).toBe(0)
    expect(alice.peer('bob')?.camOn).toBe(false)
    expect(alice.peer('bob')?.screenOn).toBe(true)
    expect(bob.peer('alice')?.camOn).toBe(true)
    expect(
      alice
        .peer('bob')
        ?.stream?.getTracks()
        .map(t => t.kind)
    ).toEqual(['audio'])
    // A still picture of the share went out for a moment; nothing else does unasked.
    await settle(PREVIEW.burstMs)
    expect(pcOf(alice, 'bob')?.transceivers[2].sender.track).toBe(null)
    expect(pcOf(bob, 'alice')?.transceivers[3].sender.track).toBe(null)
    alice.watchControl('bob', 'screen')?.set(true)
    bob.watchControl('alice', 'camera')?.set(true)
    await settle()
    expect(
      bob
        .peer('alice')
        ?.stream?.getTracks()
        .map(t => t.kind)
    ).toEqual(['audio', 'video'])
    expect(pcOf(bob, 'alice')?.transceivers[2].sender.track).toBe(null)
    expect(
      pcOf(bob, 'alice')?.transceivers[3].sender.track === (bob.screen?.video as unknown)
    ).toBe(true)
    expect(pcOf(alice, 'bob')?.transceivers[2].sender.track === alice.videoTrack).toBe(true)
  })

  test('candidates that arrive before the offer are held, then added', async () => {
    const { alice, bob } = await room()
    bob.sync(['alice', 'bob'])
    await advance(30, () => wire.some(w => w.payload.candidate), idle)
    // swap bob's offer and candidate on the wire
    const offer = wire.findIndex(w => w.payload.description)
    const cand = wire.findIndex(w => w.payload.candidate)
    expect(offer >= 0 && cand > offer).toBe(true)
    ;[wire[offer], wire[cand]] = [wire[cand], wire[offer]]
    alice.sync(['alice', 'bob'])
    await settle()
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(errors).toEqual([])
  })

  test('an invalid hosted signal cannot start a connection or leave a status behind', async () => {
    const { alice } = await room()
    const scope = { channelId: 5 }
    await alice.onSignal('bob', { candidate: { candidate: 'x'.repeat(2049) } }, scope)
    await alice.onSignal('bob', { description: { type: 'offer', sdp: 'x'.repeat(100_001) } }, scope)
    await alice.onSignal('bob', { muted: true, fk: { id: 1, k: 'x'.repeat(4096) } }, scope)
    await alice.onSignal('bob', { muted: true, sid: '1'.repeat(33) }, scope)
    expect(FakePC.all).toHaveLength(0)
    alice.sync(['alice', 'bob'])
    expect(alice.peer('bob')?.muted).toBe(false)
  })

  test('a signal for another channel is ignored', async () => {
    const { alice } = await room()
    await alice.onSignal('bob', { candidate: { candidate: 'x' } }, { channelId: 6 })
    await alice.onSignal('bob', { description: { type: 'offer', sdp: '{}' } }, { dmId: 5 })
    expect(FakePC.all).toHaveLength(0)
  })

  test('a status update creates no peer and is applied once the peer exists', async () => {
    const { alice } = await room()
    await alice.onSignal('bob', { muted: true, sid: 'b1' }, { channelId: 5 })
    expect(FakePC.all).toHaveLength(0)
    alice.sync(['alice', 'bob'])
    expect(alice.peer('bob')?.muted).toBe(true)
  })
})

describe('what the roster says', () => {
  test('a peer starts from its mic as the roster has it, and follows it until it says so itself', async () => {
    const { alice } = await room()
    alice.heardMuted = user => user === 'bob'
    alice.sync(['alice', 'bob'])
    expect(alice.peer('bob')?.muted).toBe(true)
    alice.noteMuted('bob', false)
    expect(alice.peer('bob')?.muted).toBe(false)
    alice.noteMuted('bob', true)
    expect(alice.peer('bob')?.muted).toBe(true)
    await alice.onSignal('bob', { cam: false, sid: 'b1' }, { channelId: 5 })
    alice.noteMuted('bob', false)
    expect(alice.peer('bob')?.muted).toBe(false)
    await alice.onSignal('bob', { muted: true, sid: 'b1' }, { channelId: 5 })
    alice.noteMuted('bob', false)
    expect(alice.peer('bob')?.muted).toBe(true)
  })
})

describe('closed peers', () => {
  test('a closed peer sends nothing, and its timers are cleared', async () => {
    const { alice, bob } = await room({ alice: 20, bob: 20 })
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    tamper = () => null
    await settle(5)
    const old = pcOf(bob, 'alice') as FakePC
    bob.sync(['bob'])
    const before = sent.length
    old.onicecandidate?.({ candidate: { toJSON: () => ({ candidate: 'late' }) } })
    old.onnegotiationneeded?.()
    await sleep(80)
    expect(sent.slice(before).some(w => w.from === 'bob')).toBe(false)
  })

  test('leaving stops every recovery timer', async () => {
    const { alice, bob } = await room({ alice: 20, bob: 20 })
    tamper = () => null
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle(5)
    alice.leave()
    bob.leave()
    const before = sent.length
    await sleep(80)
    expect(sent.length).toBe(before)
  })
})

describe('recovery', () => {
  test('a lost first offer is re-sent with an ICE restart', async () => {
    const { alice, bob } = await room({ alice: 40, bob: 40 })
    let dropped = 0
    tamper = w => (w.from === 'bob' && w.payload.description && dropped++ === 0 ? null : w)
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle(20)
    expect(connected(alice, 'bob')).toBe(false)
    await settle(150)
    expect(dropped >= 1).toBe(true)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(offersFrom('alice')).toHaveLength(0)
    expect(rollbacks()).toBe(0)
  })

  test('the polite side asks for a restart instead of offering', async () => {
    const { alice, bob } = await room({ alice: 30 })
    let dropped = 0
    tamper = w => (w.from === 'bob' && w.payload.description && dropped++ === 0 ? null : w)
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle(150)
    expect(sent.some(w => w.from === 'alice' && w.payload.restart === true)).toBe(true)
    expect(offersFrom('alice')).toHaveLength(0)
    expect(offersFrom('bob')).toHaveLength(2)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
  })

  test('a failed connection restarts ICE after the grace period', async () => {
    const { alice, bob } = await room({ alice: 30, bob: 30 })
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    expect(connected(alice, 'bob')).toBe(true)
    const pa = pcOf(alice, 'bob') as FakePC
    const pb = pcOf(bob, 'alice') as FakePC
    pa.setState('failed')
    pb.setState('failed')
    await settle(10)
    expect(offersFrom('bob')).toHaveLength(1)
    await settle(150)
    expect(offersFrom('bob').length >= 2).toBe(true)
    expect(offersFrom('alice')).toHaveLength(0)
    expect(pa.connectionState).toBe('connected')
    expect(pb.connectionState).toBe('connected')
    expect(pcOf(alice, 'bob') === pa).toBe(true)
  })

  test('a brief disconnect that heals by itself does not restart', async () => {
    const { alice, bob } = await room({ alice: 40, bob: 40 })
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    const pb = pcOf(bob, 'alice') as FakePC
    pb.setState('disconnected')
    await sleep(10)
    pb.setState('connected')
    await settle(100)
    expect(offersFrom('bob')).toHaveLength(1)
  })
})

describe('sessions', () => {
  test('signals for an earlier session of ours are dropped after a quick switch back', async () => {
    const { alice, bob } = await room()
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    bob.setMuted(true)
    const stale = sent.at(-1) as Wire
    expect(stale.payload.rsid === sent.find(w => w.from === 'alice')?.payload.sid).toBe(true)
    await alice.join('alice', { channelId: 6 })
    await alice.join('alice', { channelId: 5 })
    alice.sync(['alice', 'bob'])
    await settle(5)
    const fresh = pcOf(alice, 'bob') as FakePC
    expect(fresh.signalingState).toBe('stable')
    const { sid, rsid } = stale.payload
    const scope = { channelId: 5 }
    await alice.onSignal('bob', stale.payload, scope)
    await alice.onSignal('bob', { candidate: { candidate: 'old' }, sid, rsid }, scope)
    const answer = { type: 'answer' as const, sdp: JSON.stringify({ ufrag: 'old', m: [] }) }
    await alice.onSignal('bob', { description: answer, sid, rsid }, scope)
    expect(alice.peer('bob')?.muted).toBe(false)
    expect(fresh.remoteDescription).toBeNull()
    expect(errors).toEqual([])
  })

  test('a reload that keeps its room slot replaces the peer on the other side', async () => {
    const { alice, bob } = await room()
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    const old = pcOf(alice, 'bob') as FakePC
    // bob reloads; alice sees no change in the room
    bob.leave()
    const reloaded = manager('bob')
    await reloaded.join('bob', { channelId: 5 })
    reloaded.sync(['alice', 'bob'])
    await settle()
    expect(old.connectionState).toBe('closed')
    expect(connected(alice, 'bob') && connected(reloaded, 'alice')).toBe(true)
    expect(rollbacks()).toBe(0)
  })

  test('the polite side reloading is picked up through its restart request', async () => {
    const { alice, bob } = await room({ alice: 30 })
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    const old = pcOf(bob, 'alice') as FakePC
    alice.leave()
    const reloaded = manager('alice', { connectTimeoutMs: 30, graceMs: 30 })
    await reloaded.join('alice', { channelId: 5 })
    reloaded.sync(['alice', 'bob'])
    await settle(150)
    expect(old.connectionState).toBe('closed')
    expect(connected(reloaded, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(offersFrom('alice')).toHaveLength(0)
  })

  test('a legacy peer without session ids connects', async () => {
    const { alice, bob } = await room()
    tamper = w => {
      if (w.from !== 'bob') return w
      const { sid: _sid, rsid: _rsid, ...payload } = w.payload
      return { ...w, payload }
    }
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    await bob.camera(true)
    await settle()
    expect(alice.peer('bob')?.camOn).toBe(true)
    expect(offersFrom('bob')).toHaveLength(1)
  })
})

describe('joins', () => {
  test('a join superseded while waiting for the mic stops its tracks and aborts', async () => {
    const m = manager('alice')
    const first = m.join('alice', { channelId: 1 })
    const second = m.join('alice', { channelId: 2 })
    const outcome = await first.then(
      () => 'joined',
      (e: unknown) => (e instanceof JoinAborted ? 'aborted' : 'failed')
    )
    await second
    expect(outcome).toBe('aborted')
    expect(m.active()).toBe(true)
    expect((m.local as unknown as FakeStream).getTracks()[0].stopped).toBe(false)
    m.sync(['alice', 'zed'])
    await sleep(5)
    expect(sent.every(w => w.channel_id === 2)).toBe(true)
  })
})

describe('push to talk', () => {
  test('the microphone sends only while the gate is open and the person is not muted', async () => {
    const time = new ManualTime()
    const gate = new MicGate(time)
    gate.configure({ ...DEFAULT_VOICE_INPUT, mode: 'ptt', release: 100 })
    const m = manager('alice', { gate })
    await m.join('alice', { channelId: 1 })
    const mic = (m.local as unknown as FakeStream).getTracks()[0]
    expect(mic.enabled).toBe(false)
    gate.press('talk', 'Space')
    expect(mic.enabled).toBe(true)
    m.setMuted(true)
    expect(mic.enabled).toBe(false)
    m.setMuted(false)
    gate.release('talk', 'Space')
    expect(mic.enabled).toBe(true)
    await time.advance(100)
    expect(mic.enabled).toBe(false)
    m.leave()
    gate.press('talk', 'Space')
    expect(mic.enabled).toBe(false)
  })
})

describe('connection stats', () => {
  test('every connected peer answers with its report, and one that fails is left out', async () => {
    const names = ['alice', 'bob', 'carol']
    const [alice, ...others] = names.map(name => manager(name))
    for (const [i, m] of [alice, ...others].entries()) await m.join(names[i], { channelId: 5 })
    for (const m of [alice, ...others]) m.sync(names)
    await settle()
    const [toBob, toCarol] = [pcOf(alice, 'bob') as FakePC, pcOf(alice, 'carol') as FakePC]
    toBob.connectionState = 'connected'
    toCarol.connectionState = 'connecting'
    toBob.report = [{ id: 'P', type: 'candidate-pair', currentRoundTripTime: 0.02 }]
    const one = await alice.stats()
    expect(one.map(([who]) => who)).toEqual(['bob'])
    expect([...one[0][1]]).toEqual(toBob.report)
    toCarol.connectionState = 'connected'
    expect((await alice.stats()).map(([who]) => who).sort()).toEqual(['bob', 'carol'])
    toCarol.report = null
    expect((await alice.stats()).map(([who]) => who)).toEqual(['bob'])
  })
})

describe('screen share', () => {
  const display = (audio: boolean) => {
    const nav = g.navigator as { mediaDevices: Record<string, unknown> }
    nav.mediaDevices.getDisplayMedia = async () =>
      new FakeStream([new FakeTrack('video'), ...(audio ? [new FakeTrack('audio')] : [])])
  }

  async function pair() {
    const { alice, bob } = await room()
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    return { alice, bob }
  }

  test('camera and screen choices stop outgoing and incoming tracks independently', async () => {
    display(true)
    const { alice, bob } = await pair()
    await Promise.all([alice.camera(true), bob.camera(true), alice.share(true), bob.share(true)])
    await settle()
    alice.watchControl('bob', 'camera')?.set(true)
    alice.watchControl('bob', 'screen')?.set(true)
    await settle()
    const cam = alice.videoTrack as unknown as FakeTrack
    const capture = alice.screen as unknown as { video: FakeTrack; audio: FakeTrack }
    alice.setMediaChoices({ cameraAllowed: false, screenAllowed: true })
    expect(cam.stopped).toBe(true)
    expect(alice.peer('bob')?.stream?.getVideoTracks()).toHaveLength(0)
    expect(alice.peer('bob')?.screenOn).toBe(true)
    expect(alice.remoteStreams().map(([key]) => key)).toContain('bob:screen')
    await bob.camera(false)
    await bob.camera(true)
    await settle()
    expect(alice.peer('bob')?.camOn).toBe(false)
    expect(alice.peer('bob')?.stream?.getAudioTracks()).toHaveLength(1)
    alice.setMediaChoices({ cameraAllowed: true, screenAllowed: false })
    await settle()
    expect(capture.video.stopped && capture.audio.stopped).toBe(true)
    expect(alice.sharing).toBe(false)
    expect(alice.videoTrack).toBe(null)
    expect(alice.peer('bob')?.screenOn).toBe(false)
    expect(alice.peer('bob')?.screen?.getTracks() ?? []).toHaveLength(0)
    expect(alice.remoteStreams().map(([key]) => key)).toEqual(['bob'])
    await alice.camera(true)
    await alice.share(true)
    expect(alice.videoTrack).not.toBe(null)
    expect(alice.sharing).toBe(false)
    expect(connected(alice, 'bob')).toBe(true)
  })

  test('a picker opened before a choice was switched off cannot restart that capture', async () => {
    display(true)
    const { alice } = await pair()
    const nav = g.navigator as { mediaDevices: Record<string, unknown> }
    let picked: (stream: FakeStream) => void = () => {}
    nav.mediaDevices.getUserMedia = () =>
      new Promise(resolve => {
        picked = resolve
      })
    const pending = alice.camera(true)
    alice.setMediaChoices({ cameraAllowed: false, screenAllowed: true })
    alice.setMediaChoices({ cameraAllowed: true, screenAllowed: true })
    const track = new FakeTrack('video')
    picked(new FakeStream([track]))
    await pending
    expect(track.stopped).toBe(true)
    expect(alice.videoTrack).toBe(null)
  })

  test('a share with the camera on goes out on its own slots, with no renegotiation', async () => {
    display(true)
    const { alice, bob } = await pair()
    await alice.camera(true)
    await alice.share(true)
    await settle(PREVIEW.burstMs)
    const pc = pcOf(alice, 'bob') as FakePC
    expect([0, 2, 3].map(i => pc.transceivers[i].sender.track)).toEqual([null, null, null])
    expect(bob.remoteStreams().map(([key]) => key)).toEqual(['alice'])
    bob.watchControl('alice', 'camera')?.set(true)
    bob.watchControl('alice', 'screen')?.set(true)
    await settle()
    expect(pc.transceivers[0].sender.track === (alice.screen?.audio as unknown)).toBe(true)
    expect(pc.transceivers[2].sender.track === alice.videoTrack).toBe(true)
    expect(pc.transceivers[3].sender.track === (alice.screen?.video as unknown)).toBe(true)
    expect(alice.screen?.video.contentHint).toBe('text')
    const seen = bob.peer('alice')
    expect(seen?.camOn).toBe(true)
    expect(seen?.screenOn).toBe(true)
    expect(typeof seen?.shareId).toBe('string')
    const screen = (seen?.screen as unknown as FakeStream).getTracks().map(t => t.kind)
    expect(screen).toEqual(['video', 'audio'])
    expect(bob.remoteStreams().map(([k]) => k)).toEqual(['alice', 'alice:screen'])
    expect(offersFrom('bob')).toHaveLength(1)
    expect(offersFrom('alice')).toHaveLength(0)
    expect(rollbacks()).toBe(0)
  })

  test('the browser ending the capture stops the share and tells the peers', async () => {
    display(false)
    const { alice, bob } = await pair()
    await bob.share(true)
    await settle()
    const first = alice.peer('bob')?.shareId
    expect(alice.peer('bob')?.screenOn).toBe(true)
    const track = bob.screen?.video as unknown as FakeTrack
    track.onended?.()
    await settle()
    expect(bob.sharing).toBe(false)
    expect(bob.screenStream).toBe(null)
    expect(alice.peer('bob')?.screenOn).toBe(false)
    expect(alice.peer('bob')?.shareId).toBe(null)
    expect(pcOf(bob, 'alice')?.transceivers[3].sender.track).toBe(null)
    await bob.share(true)
    await settle()
    expect(alice.peer('bob')?.shareId === first).toBe(false)
    expect(offersFrom('bob')).toHaveLength(1)
  })

  test('someone joining an active share can watch it after joining', async () => {
    display(false)
    const { alice, bob } = await room()
    await bob.share(true)
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    expect(alice.peer('bob')?.screenOn).toBe(true)
    expect(pcOf(bob, 'alice')?.transceivers[3].sender.track).toBeNull()
    alice.watchControl('bob', 'screen')?.set(true)
    await settle()
    expect(
      pcOf(bob, 'alice')?.transceivers[3].sender.track === (bob.screen?.video as unknown)
    ).toBe(true)
    await alice.share(true)
    await settle(PREVIEW.burstMs)
    expect(bob.peer('alice')?.screenOn).toBe(true)
    expect(pcOf(alice, 'bob')?.transceivers[3].sender.track).toBeNull()
    bob.watchControl('alice', 'screen')?.set(true)
    await settle()
    expect(
      pcOf(alice, 'bob')?.transceivers[3].sender.track === (alice.screen?.video as unknown)
    ).toBe(true)
  })

  test('changing what is shared keeps the share and the people watching it', async () => {
    display(true)
    const { alice, bob } = await pair()
    await alice.share(true)
    await settle()
    bob.watchControl('alice', 'screen')?.set(true)
    await settle()
    const first = alice.screen as unknown as { video: FakeTrack; audio: FakeTrack }
    const id = alice.shareId
    await alice.changeShare()
    await settle()
    const next = alice.screen as unknown as { video: FakeTrack; audio: FakeTrack }
    expect(next === first).toBe(false)
    expect(first.video.stopped && first.audio.stopped).toBe(true)
    expect(alice.shareId).toBe(id)
    expect(bob.peer('alice')?.shareId).toBe(id)
    expect(bob.watchControl('alice', 'screen')?.watching).toBe(true)
    const pc = pcOf(alice, 'bob') as FakePC
    expect(pc.transceivers[3].sender.track === next.video).toBe(true)
    expect(pc.transceivers[0].sender.track === next.audio).toBe(true)
    expect(offersFrom('alice')).toHaveLength(0)
    expect(rollbacks()).toBe(0)
  })

  // The other side's connection counts as up, so it asks for pictures of a share it sees.
  const linkUp = (m: RtcManager, user: string) => {
    ;(pcOf(m, user) as FakePC).connectionState = 'connected'
  }
  const FULL = { maxBitrate: 4_500_000, maxFramerate: 30 }

  test('someone who is not watching gets one picture of the share for a moment, never its audio', async () => {
    display(true)
    const { alice, bob } = await pair()
    linkUp(bob, 'alice')
    await alice.share(true)
    await settle()
    const capture = alice.screen as unknown as { video: FakeTrack; audio: FakeTrack }
    const pc = pcOf(alice, 'bob') as FakePC
    const [audio, , , video] = pc.transceivers.map(t => t.sender)
    expect(sent.filter(w => w.from === 'bob' && w.payload.preview !== undefined)).toHaveLength(1)
    expect(sent.find(w => w.payload.preview !== undefined)?.payload.preview).toBe(
      alice.shareId ?? undefined
    )
    expect(video.track === capture.video).toBe(true)
    expect(audio.track).toBeNull()
    expect(video.params.encodings[0]).toEqual({ maxBitrate: 150_000, maxFramerate: 5 })
    expect(bob.remoteStreams().map(([key]) => key)).not.toContain('alice:screen')
    expect(bob.peer('alice')?.screen?.getVideoTracks() ?? []).toHaveLength(0)
    await settle(PREVIEW.burstMs)
    expect(video.track).toBeNull()
    expect(audio.track).toBeNull()
    expect(offersFrom('alice')).toHaveLength(0)
  })

  test('watching while a picture is on its way takes the share whole, and the end of the picture leaves it', async () => {
    display(true)
    const { alice, bob } = await pair()
    linkUp(bob, 'alice')
    await alice.share(true)
    await settle()
    const capture = alice.screen as unknown as { video: FakeTrack; audio: FakeTrack }
    const [audio, , , video] = (pcOf(alice, 'bob') as FakePC).transceivers.map(t => t.sender)
    expect(video.track === capture.video).toBe(true)
    bob.watchControl('alice', 'screen')?.set(true)
    await settle()
    expect(audio.track === capture.audio).toBe(true)
    expect(video.params.encodings[0]).toEqual(FULL)
    await settle(PREVIEW.burstMs)
    expect(video.track === capture.video).toBe(true)
    expect(audio.track === capture.audio).toBe(true)
    expect(video.params.encodings[0]).toEqual(FULL)
  })

  test('a share that ends takes its picture with it, and a sharer who shares no preview sends none', async () => {
    display(false)
    const { alice, bob } = await pair()
    linkUp(bob, 'alice')
    await alice.share(true)
    await settle()
    const video = (pcOf(alice, 'bob') as FakePC).transceivers[3].sender
    expect(video.track).not.toBeNull()
    await alice.share(false)
    await settle()
    expect(video.track).toBeNull()
    alice.leave()
    bob.leave()
    const carol = manager('carol', { screen: { ...PLAIN_SHARE, preview: () => false } })
    const dan = manager('dan')
    await carol.join('carol', { channelId: 6 })
    await dan.join('dan', { channelId: 6 })
    carol.sync(['carol', 'dan'])
    dan.sync(['carol', 'dan'])
    await settle()
    linkUp(dan, 'carol')
    await carol.share(true)
    await settle()
    expect(sent.some(w => w.from === 'dan' && w.payload.preview === carol.shareId)).toBe(true)
    expect((pcOf(carol, 'dan') as FakePC).transceivers[3].sender.track).toBeNull()
  })

  test('a share we are not watching is kept as a picture, and dropped while we watch it', async () => {
    display(false)
    const grabbed: RTCRtpReceiver[] = []
    const alice = manager('alice')
    const bob = manager('bob', {
      grabFrame: (receiver, asked) => {
        grabbed.push(receiver)
        asked()
        return Promise.resolve(new Blob(['frame'], { type: 'image/jpeg' }))
      },
    })
    await alice.join('alice', { channelId: 5 })
    await bob.join('bob', { channelId: 5 })
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    expect(bob.peer('alice')?.picture).toBeNull()
    linkUp(bob, 'alice')
    await alice.share(true)
    await settle()
    const incoming = (pcOf(bob, 'alice') as FakePC).transceivers[3].receiver
    expect(grabbed).toHaveLength(1)
    expect(grabbed[0] === (incoming as unknown)).toBe(true)
    expect(bob.peer('alice')?.picture?.startsWith('blob:')).toBe(true)
    bob.watchControl('alice', 'screen')?.set(true)
    await settle()
    expect(bob.peer('alice')?.picture).toBeNull()
    bob.watchControl('alice', 'screen')?.set(false)
    await settle()
    expect(grabbed).toHaveLength(2)
    expect(bob.peer('alice')?.picture?.startsWith('blob:')).toBe(true)
    await alice.share(false)
    await settle()
    expect(bob.peer('alice')?.picture).toBeNull()
  })

  test('a closed picker while changing leaves the share as it is', async () => {
    display(false)
    const { alice, bob } = await pair()
    await alice.share(true)
    await settle()
    const first = alice.screen
    const nav = g.navigator as { mediaDevices: Record<string, unknown> }
    nav.mediaDevices.getDisplayMedia = async () => {
      throw Object.assign(new Error('closed'), { name: 'AbortError' })
    }
    await alice.changeShare()
    await settle()
    expect(alice.screen === first).toBe(true)
    expect((first?.video as unknown as FakeTrack).stopped).toBe(false)
    expect(bob.peer('alice')?.screenOn).toBe(true)
    await alice.share(false)
    await alice.changeShare()
    expect(alice.sharing).toBe(false)
  })

  test('a running share follows the share setting of the device', async () => {
    display(false)
    let options: ShareOptions = { ...DEFAULT_SHARE_OPTIONS }
    const listeners = new Set<() => void>()
    const screen: ShareSource = {
      from: () => ({ kind: 'screen' }),
      target: () => shareTarget(options, DEFAULT_SHARE_CAPS),
      audio: () => options.audio,
      preview: () => options.preview,
      subscribe: fn => {
        listeners.add(fn)
        return () => void listeners.delete(fn)
      },
    }
    const alice = manager('alice', { screen })
    const bob = manager('bob')
    await alice.join('alice', { channelId: 5 })
    await bob.join('bob', { channelId: 5 })
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    await alice.share(true)
    await settle()
    bob.watchControl('alice', 'screen')?.set(true)
    await settle()
    const sender = (pcOf(alice, 'bob') as FakePC).transceivers[3].sender
    expect(sender.params.encodings[0]).toEqual({ maxBitrate: 4_500_000, maxFramerate: 30 })
    options = { ...options, preset: 'smooth' }
    for (const fn of listeners) fn()
    await settle()
    expect(alice.screen?.video.contentHint).toBe('motion')
    expect(sender.params.encodings[0]).toEqual({ maxBitrate: 6_000_000, maxFramerate: 60 })
    alice.leave()
    expect(listeners.size).toBe(0)
  })

  test('leaving stops the capture, and a share that resolves after leaving is dropped', async () => {
    display(true)
    const { alice } = await pair()
    await alice.share(true)
    const { video, audio } = alice.screen as unknown as { video: FakeTrack; audio: FakeTrack }
    alice.leave()
    expect(video.stopped && audio.stopped).toBe(true)
    expect(alice.sharing).toBe(false)
    await alice.join('alice', { channelId: 5 })
    const pending = alice.share(true)
    alice.leave()
    await pending
    expect(alice.sharing).toBe(false)
  })

  test('a closed picker is not an error', async () => {
    const nav = g.navigator as { mediaDevices: Record<string, unknown> }
    nav.mediaDevices.getDisplayMedia = async () => {
      throw Object.assign(new Error('denied'), { name: 'NotAllowedError' })
    }
    const { alice } = await pair()
    await alice.share(true)
    expect(alice.sharing).toBe(false)
  })

  test('an older session receives voice and no captured video', async () => {
    display(false)
    const { alice, bob } = await room()
    tamper = w => {
      if (w.from !== 'bob') return w
      const { sid: _sid, rsid: _rsid, ...payload } = w.payload
      return { ...w, payload }
    }
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    const cam = () => pcOf(alice, 'bob')?.transceivers[2].sender.track
    const screen = () => pcOf(alice, 'bob')?.transceivers[3].sender.track
    await alice.share(true)
    await settle()
    expect(cam()).toBeNull()
    expect(screen()).toBe(null)
    expect(bob.peer('alice')?.camOn).toBe(false)
    alice.setMediaChoices({ cameraAllowed: false, screenAllowed: true })
    await settle()
    expect(cam()).toBe(null)
    expect(bob.peer('alice')?.camOn).toBe(false)
    alice.setMediaChoices({ cameraAllowed: true, screenAllowed: true })
    await settle()
    expect(cam()).toBeNull()
    await alice.camera(true)
    await settle()
    expect(cam()).toBeNull()
    expect(screen()).toBe(null)
    await alice.camera(false)
    await settle()
    expect(cam()).toBeNull()
    expect(bob.peer('alice')?.camOn).toBe(false)
    await alice.share(false)
    await settle()
    expect(cam()).toBe(null)
    expect(bob.peer('alice')?.camOn).toBe(false)
    expect(pcOf(alice, 'bob')?.transceivers.map(t => t.sender.track?.id)).toContain(
      alice.local?.getAudioTracks()[0]?.id
    )
    expect(offersFrom('alice')).toHaveLength(0)
  })

  test('a peer with session ids never gets the screen on the camera slot', async () => {
    display(false)
    const { alice, bob } = await pair()
    await alice.share(true)
    await settle()
    expect(pcOf(alice, 'bob')?.transceivers[2].sender.track).toBe(null)
    expect(bob.peer('alice')?.camOn).toBe(false)
    expect(bob.peer('alice')?.screenOn).toBe(true)
  })

  test('a share status from someone without a peer yet is held', async () => {
    const { alice } = await room()
    await alice.onSignal('bob', { screen: true, sid: 'b1' }, { channelId: 5 })
    await alice.onSignal('bob', { muted: true, sid: 'b1' }, { channelId: 5 })
    alice.sync(['alice', 'bob'])
    expect(alice.peer('bob')?.screenOn).toBe(true)
    expect(alice.peer('bob')?.muted).toBe(true)
  })

  test('a share offered before meeting two older peers stays off both connections', async () => {
    display(true)
    // alice is polite towards bob and impolite towards aaron.
    const { alice, bob } = await room()
    const aaron = manager('aaron')
    await aaron.join('aaron', { channelId: 5 })
    await alice.share(true)
    tamper = w => {
      if (w.from !== 'bob' && w.from !== 'aaron') return w
      const { sid: _sid, rsid: _rsid, ...payload } = w.payload
      return { ...w, payload }
    }
    for (const m of [alice, bob, aaron]) m.sync(['alice', 'bob', 'aaron'])
    await settle()
    for (const [name, m] of [
      ['bob', bob],
      ['aaron', aaron],
    ] as const) {
      const slots = (pcOf(alice, name) as FakePC).transceivers
      const at = (kind: 'video', n: number) => slots.filter(t => t.kind === kind)[n]?.sender.track
      expect(connected(alice, name)).toBe(true)
      expect(at('video', 0) ?? null).toBe(null)
      expect(at('video', 1) ?? null).toBe(null)
      expect(m.peer('alice')?.camOn).toBe(false)
    }
    expect(offersFrom('alice')).toHaveLength(1)
  })

  test('one peer failing to take the share does not keep it from the others', async () => {
    display(false)
    const { alice, bob } = await room()
    const carol = manager('carol')
    await carol.join('carol', { channelId: 5 })
    for (const m of [alice, bob, carol]) m.sync(['alice', 'bob', 'carol'])
    await settle()
    const broken = (pcOf(alice, 'bob') as FakePC).transceivers[3].sender
    broken.replaceTrack = async () => {
      throw new Error('closed')
    }
    await alice.share(true)
    await settle()
    bob.watchControl('alice', 'screen')?.set(true)
    carol.watchControl('alice', 'screen')?.set(true)
    await settle()
    expect(alice.sharing).toBe(true)
    expect(
      pcOf(alice, 'carol')?.transceivers[3].sender.track === (alice.screen?.video as unknown)
    ).toBe(true)
    expect(carol.peer('alice')?.screenOn).toBe(true)
    expect(bob.peer('alice')?.screenOn).toBe(true)
    expect(errors.some(e => e[0] === 'rtc step' && e[1] === 'rtc_watch')).toBe(true)
  })

  test('one peer failing to take the camera does not keep it from the others', async () => {
    const { alice, bob } = await room()
    const carol = manager('carol')
    await carol.join('carol', { channelId: 5 })
    for (const m of [alice, bob, carol]) m.sync(['alice', 'bob', 'carol'])
    await settle()
    const broken = (pcOf(alice, 'bob') as FakePC).transceivers[2].sender
    broken.replaceTrack = async () => {
      throw new Error('closed')
    }
    await alice.camera(true)
    await settle()
    bob.watchControl('alice', 'camera')?.set(true)
    carol.watchControl('alice', 'camera')?.set(true)
    await settle()
    expect(pcOf(alice, 'carol')?.transceivers[2].sender.track === alice.videoTrack).toBe(true)
    expect(carol.peer('alice')?.camOn).toBe(true)
    expect(errors.some(e => e[0] === 'rtc step' && e[1] === 'rtc_watch')).toBe(true)
  })
})

// A media server that takes every call above `at` people; each link it opens is kept for the test
// to drive.
const fakeServer = (at: number, extra: Partial<SfuPlan> = {}) => {
  const links: {
    events: SfuEvents
    mic: MediaStreamTrack | null
    left: boolean
    session: string
    sent: [string, unknown][]
    tuned: string[]
    shown: { cameras: string[]; screens: string[] }[]
  }[] = []
  const plan: SfuPlan = {
    offered: () => true,
    at: () => at,
    e2ee: () => 'none',
    ...extra,
    open: (target, events) => {
      const session = extra.session?.(target) ?? ''
      const link = {
        events,
        mic: null as MediaStreamTrack | null,
        left: false,
        session,
        sent: [] as [string, unknown][],
        tuned: [] as string[],
        shown: [] as { cameras: string[]; screens: string[] }[],
      }
      links.push(link)
      return {
        join: async mic => {
          link.mic = mic
        },
        microphone: async mic => {
          link.mic = mic
        },
        leave: () => {
          link.left = true
        },
        send: async (source, track, tune) => {
          link.sent.push([source, track])
          if (tune) link.tuned.push(source)
        },
        show: ({ cameras, screens }) => {
          link.shown.push({
            cameras: [...cameras].map(([u, q]) => `${u}:${q}`).sort(),
            screens: [...screens].sort(),
          })
        },
        refresh: () => {},
      }
    },
  }
  return { plan, links }
}

type Slots = { slots: { mic?: { sender: FakeSender } } }
const micTo = (m: RtcManager, user: string): unknown =>
  (m as unknown as { peers: Map<string, Slots> }).peers.get(user)?.slots.mic?.sender.track ?? null
const local = (m: RtcManager): unknown => m.local?.getAudioTracks()[0] ?? null
const heardMic = (m: RtcManager, user: string): unknown => m.peer(user)?.stream?.getAudioTracks()[0]

describe('changing call devices', () => {
  test('the mesh and the media server get the gated replacement without another negotiation', async () => {
    const devices = new VoiceDevices(null)
    const gate = new MicGate(new ManualTime())
    gate.configure({ ...DEFAULT_VOICE_INPUT, mode: 'ptt' })
    const { links, plan } = fakeServer(1)
    const alice = manager('alice', { gate, sfu: plan, mic: { ...RAW_MIC, devices: () => devices } })
    const bob = manager('bob')
    const target = { channelId: 5 }
    await alice.join('alice', target)
    await bob.join('bob', target)
    for (const m of [alice, bob]) m.sync(['alice', 'bob'])
    await settle()
    const old = local(alice) as FakeTrack
    const copy = links[0].mic as unknown as FakeTrack
    const offers = offersFrom('alice').length + offersFrom('bob').length
    expect(await devices.choose('audioinput', 'usb')).toBe(true)
    await settle()
    expect(old.stopped && copy.stopped).toBe(true)
    const next = local(alice) as FakeTrack
    expect(next).not.toBe(old)
    expect(micTo(alice, 'bob')).toBe(next)
    expect(next.enabled).toBe(false)
    expect(links[0].mic?.enabled).toBe(false)
    gate.press('talk', 'Space')
    expect(next.enabled).toBe(true)
    expect(links[0].mic?.enabled).toBe(true)
    alice.setMuted(true)
    await devices.choose('audioinput', '')
    await settle()
    expect((local(alice) as FakeTrack).enabled).toBe(false)
    expect(links[0].mic?.enabled).toBe(false)
    expect(offersFrom('alice').length + offersFrom('bob').length).toBe(offers)
  })

  test('a live camera replacement keeps viewers, remains separate from the microphone and stops on leave', async () => {
    const devices = new VoiceDevices(null)
    const alice = manager('alice', { mic: { ...RAW_MIC, devices: () => devices } })
    const bob = manager('bob')
    await alice.join('alice', { channelId: 5 })
    await bob.join('bob', { channelId: 5 })
    for (const m of [alice, bob]) m.sync(['alice', 'bob'])
    await settle()
    await devices.choose('videoinput', 'front')
    expect(alice.videoTrack).toBeNull()
    await alice.camera(true)
    await settle()
    bob.watchControl('alice', 'camera')?.set(true)
    await settle()
    const old = alice.videoTrack as unknown as FakeTrack
    await devices.choose('audioinput', 'desk')
    expect(old.stopped).toBe(false)
    expect(await devices.choose('videoinput', 'back')).toBe(true)
    await settle()
    const next = alice.videoTrack as unknown as FakeTrack
    expect(old.stopped).toBe(true)
    expect(next).not.toBe(old)
    expect(pcOf(alice, 'bob')?.transceivers[2].sender.track).toBe(next)
    alice.leave()
    expect(next.stopped).toBe(true)
  })

  test('a stalled mesh sender cannot keep a live camera switch pending', async () => {
    const devices = new VoiceDevices(null)
    const alice = manager('alice', { mic: { ...RAW_MIC, devices: () => devices } })
    const bob = manager('bob')
    await alice.join('alice', { channelId: 5 })
    await bob.join('bob', { channelId: 5 })
    for (const m of [alice, bob]) m.sync(['alice', 'bob'])
    await settle()
    await alice.camera(true)
    await settle()
    bob.watchControl('alice', 'camera')?.set(true)
    await settle()
    const sender = (pcOf(alice, 'bob') as FakePC).transceivers[2].sender
    let release!: () => void
    sender.replaceTrack = () =>
      new Promise<void>(resolve => {
        release = resolve
      })
    const old = alice.videoTrack as unknown as FakeTrack
    const switched = devices.choose('videoinput', 'usb')
    await drain()
    expect(devices.current('videoinput')).toBe('usb')
    expect(old.stopped).toBe(true)
    release()
    expect(await switched).toBe(true)
  })

  test('leaving while a replacement is pending closes the late capture', async () => {
    const devices = new VoiceDevices(null)
    const m = manager('alice', { mic: { ...RAW_MIC, devices: () => devices } })
    await m.join('alice', { channelId: 5 })
    let grant!: () => void
    const track = new FakeTrack('audio')
    g.navigator = {
      mediaDevices: {
        getUserMedia: () =>
          new Promise(resolve => {
            grant = () => resolve(new FakeStream([track]))
          }),
      },
    }
    const pending = devices.choose('audioinput', 'late')
    m.leave()
    grant()
    expect(await pending).toBe(false)
    expect(track.stopped).toBe(true)
    expect(devices.current('audioinput')).toBe('')
  })
})

describe('the media server', () => {
  async function call(at: number, extra: Partial<SfuPlan> = {}) {
    const servers = ['alice', 'bob', 'carol'].map(() => fakeServer(at, extra))
    const [alice, bob, carol] = ['alice', 'bob', 'carol'].map((name, i) =>
      manager(name, { sfu: servers[i].plan })
    )
    for (const [m, name] of [
      [alice, 'alice'],
      [bob, 'bob'],
      [carol, 'carol'],
    ] as const)
      await m.join(name, { channelId: 5 })
    for (const m of [alice, bob, carol]) m.sync(['alice', 'bob', 'carol'])
    await settle()
    return { alice, bob, carol, servers }
  }

  test('a call at its threshold stays on the mesh', async () => {
    const { alice, servers } = await call(3)
    expect(servers[0].links).toHaveLength(0)
    expect(alice.transport()).toBe('mesh')
    expect(micTo(alice, 'bob')).toBe(local(alice))
  })

  test('above it the microphone goes up once, and each voice comes from the server', async () => {
    const { alice, servers } = await call(2)
    const [link] = servers[0].links
    expect(link.mic).not.toBeNull()
    expect(link.mic as unknown).not.toBe(local(alice))
    const fromBob = new FakeTrack('audio') as unknown as MediaStreamTrack
    link.events.track('bob', fromBob, 'audio')
    await settle()
    expect(alice.transport()).toBe('hybrid')
    expect(micTo(alice, 'bob')).toBeNull()
    expect(micTo(alice, 'carol')).toBe(local(alice))
    expect(heardMic(alice, 'bob')).toBe(fromBob)
    link.events.track('carol', new FakeTrack('audio') as unknown as MediaStreamTrack, 'audio')
    await settle()
    expect(alice.transport()).toBe('sfu')
    expect(micTo(alice, 'carol')).toBeNull()
  })

  test('a quiet member stays on the relay when a receiver is retired', async () => {
    const { alice, servers } = await call(2)
    const [link] = servers[0].links
    link.events.peer?.('bob', true)
    link.events.peer?.('carol', true)
    await settle()
    expect(alice.transport()).toBe('sfu')
    expect(heardMic(alice, 'bob')).toBeUndefined()
    expect(micTo(alice, 'bob')).toBeNull()
    const mic = new FakeTrack('audio') as unknown as MediaStreamTrack
    link.events.track('bob', mic, 'audio')
    expect(heardMic(alice, 'bob')).toBe(mic)
    link.events.retire?.('bob', mic, 'audio')
    await settle()
    expect(heardMic(alice, 'bob')).toBeUndefined()
    expect(micTo(alice, 'bob')).toBeNull()
    expect(alice.transport()).toBe('sfu')
    link.events.gone('bob')
    await settle()
    expect(alice.transport()).toBe('hybrid')
    expect(micTo(alice, 'bob')).toBe(local(alice))
  })

  test('when the server refuses or drops the call, every voice is back on the mesh at once', async () => {
    const { alice, servers } = await call(2)
    const [link] = servers[0].links
    const relayed = [new FakeTrack('audio'), new FakeTrack('audio')]
    link.events.track('bob', relayed[0] as unknown as MediaStreamTrack, 'audio')
    link.events.track('carol', relayed[1] as unknown as MediaStreamTrack, 'audio')
    await settle()
    expect(alice.transport()).toBe('sfu')
    link.events.ended()
    await settle()
    expect(alice.transport()).toBe('mesh')
    expect(link.left).toBe(true)
    expect((link.mic as unknown as FakeTrack).stopped).toBe(true)
    for (const user of ['bob', 'carol']) {
      expect(micTo(alice, user)).toBe(local(alice))
      const heard = heardMic(alice, user)
      expect(heard instanceof FakeTrack).toBe(true)
      expect(relayed).not.toContain(heard as FakeTrack)
    }
    alice.sync(['alice', 'bob', 'carol', 'dan'])
    await settle(RETRY_MS / 2)
    expect(servers[0].links).toHaveLength(1)
    await settle(RETRY_MS)
    alice.sync(['alice', 'bob', 'carol', 'dan'])
    await settle()
    expect(servers[0].links).toHaveLength(2)
  })

  test('a quiet room retries a failed relay without a roster change', async () => {
    const { alice, servers } = await call(2)
    servers[0].links[0].events.ended()
    await settle(RETRY_MS / 2)
    expect(servers[0].links).toHaveLength(1)
    await settle(RETRY_MS)
    expect(servers[0].links).toHaveLength(2)
    alice.leave()
    await settle(RETRY_MS)
    expect(servers[0].links).toHaveLength(2)
  })

  test('losing the relay feature bypasses the head-count hold-down', async () => {
    let offered = true
    const { alice, servers } = await call(2, { offered: () => offered })
    const [link] = servers[0].links
    link.events.track('bob', new FakeTrack('audio') as unknown as MediaStreamTrack, 'audio')
    await settle()
    offered = false
    alice.refreshTransport()
    expect(link.left).toBe(true)
    expect((link.mic as unknown as FakeTrack).stopped).toBe(true)
    await settle()
    expect(micTo(alice, 'bob')).toBe(local(alice))
  })

  test('revoking video reaches the relay before waiting for peer negotiation', async () => {
    const { alice, servers } = await call(2)
    const [link] = servers[0].links
    await alice.camera(true)
    await alice.share(true)
    alice.setMediaChoices({ cameraAllowed: false, screenAllowed: false })
    expect(link.sent.slice(-3)).toEqual([
      ['camera', null],
      ['screen_audio', null],
      ['screen', null],
    ])
    await settle()
  })

  test('a withheld participant keeps media off the relay until allowed', async () => {
    const { alice, servers } = await call(2)
    const [link] = servers[0].links
    alice.relink({ keys: null, plain: [], withheld: ['bob'] })
    expect(link.left).toBe(true)
    await settle()
    expect(micTo(alice, 'bob')).toBeNull()
    expect(micTo(alice, 'carol')).toBe(local(alice))
    alice.sync(['alice', 'bob', 'carol'])
    expect(servers[0].links).toHaveLength(1)
    alice.relink({ keys: null, plain: [], withheld: [] })
    await settle()
    expect(servers[0].links).toHaveLength(2)
  })

  test('falling to the threshold leaves the server after the hold-down', async () => {
    const { alice, servers } = await call(2)
    const [link] = servers[0].links
    link.events.track('bob', new FakeTrack('audio') as unknown as MediaStreamTrack, 'audio')
    await settle(HOLD_MS)
    alice.sync(['alice', 'bob'])
    await settle(HOLD_MS / 2)
    expect(link.left).toBe(false)
    expect(micTo(alice, 'bob')).toBeNull()
    await settle(HOLD_MS)
    expect(link.left).toBe(true)
    expect(alice.transport()).toBe('mesh')
    expect(micTo(alice, 'bob')).toBe(local(alice))
  })

  test('peers that can not use the server keep their mesh links, and none of them keeps it off', async () => {
    const mesh = new Set(['carol'])
    const { alice, servers } = await call(2, { peerOk: (_t, user) => !mesh.has(user) })
    const [link] = servers[0].links
    link.events.track('bob', new FakeTrack('audio') as unknown as MediaStreamTrack, 'audio')
    await settle()
    expect(alice.transport()).toBe('hybrid')
    expect(micTo(alice, 'bob')).toBeNull()
    expect(micTo(alice, 'carol')).toBe(local(alice))
    const lone = fakeServer(2, { peerOk: () => false })
    const dave = manager('dave', { sfu: lone.plan })
    await dave.join('dave', { channelId: 5 })
    dave.sync(['dave', 'erin', 'frank'])
    await settle()
    expect(lone.links).toHaveLength(0)
  })

  test('a withdrawn peer resumes mesh immediately and ignores late relay tracks', async () => {
    const allowed = new Set(['bob', 'carol'])
    const { alice, servers } = await call(2, { peerOk: (_t, user) => allowed.has(user) })
    const [link] = servers[0].links
    const incoming = (user: string) =>
      link.events.track(user, new FakeTrack('audio') as unknown as MediaStreamTrack, 'audio')
    incoming('bob')
    incoming('carol')
    await settle()
    expect(alice.transport()).toBe('sfu')
    allowed.delete('bob')
    alice.refreshTransport()
    incoming('bob')
    await settle()
    expect(alice.transport()).toBe('hybrid')
    expect(micTo(alice, 'bob')).toBe(local(alice))
    expect(micTo(alice, 'carol')).toBeNull()
    allowed.clear()
    alice.refreshTransport()
    expect(link.left).toBe(true)
    expect(alice.transport()).toBe('mesh')
  })

  test('a new call on the server moves the link there', async () => {
    let session = 'one'
    const { alice, servers } = await call(2, { session: () => session })
    expect(servers[0].links.map(l => l.session)).toEqual(['one'])
    session = 'two'
    alice.sync(['alice', 'bob', 'carol'])
    await settle()
    expect(servers[0].links.map(l => [l.session, l.left])).toEqual([
      ['one', true],
      ['two', false],
    ])
  })

  test('the camera goes up once as a copy, and video comes down only where it is drawn and watched', async () => {
    const { alice, bob, servers } = await call(2)
    const [link] = servers[0].links
    link.events.track('bob', new FakeTrack('audio') as unknown as MediaStreamTrack, 'audio')
    link.events.track('carol', new FakeTrack('audio') as unknown as MediaStreamTrack, 'audio')
    await settle()
    expect(link.shown.at(-1)).toEqual({ cameras: [], screens: [] })
    await alice.camera(true)
    await settle()
    const [source, copy] = link.sent.at(-1)!
    expect(source).toBe('camera')
    expect(copy instanceof FakeTrack && copy !== (alice.videoTrack as unknown)).toBe(true)

    await Promise.all([bob.camera(true), bob.share(true)])
    await settle()
    const going = servers[1].links[0].sent.filter(s => s[1] !== null).map(s => s[0])
    expect(going.sort()).toEqual(['camera', 'screen'])
    expect(servers[1].links[0].tuned).toEqual(['screen'])
    const stage = Symbol('stage')
    alice.show(
      stage,
      new Map([
        ['bob', 'l'],
        ['carol', 'h'],
      ])
    )
    expect(link.shown.at(-1)).toEqual({ cameras: [], screens: [] })
    alice.watchControl('bob', 'camera')?.set(true)
    alice.watchControl('bob', 'screen')?.set(true)
    expect(link.shown.at(-1)).toEqual({ cameras: ['bob:l'], screens: ['bob'] })
    const pane = Symbol('pane')
    alice.show(pane, new Map([['bob', 'm']]))
    expect(link.shown.at(-1)).toEqual({ cameras: ['bob:m'], screens: ['bob'] })
    alice.show(pane, null)
    expect(link.shown.at(-1)).toEqual({ cameras: ['bob:l'], screens: ['bob'] })

    const camBob = new FakeTrack('video')
    link.events.track('bob', camBob as unknown as MediaStreamTrack, 'camera')
    await settle()
    expect(pcOf(alice, 'bob')?.transceivers[2].sender.track).toBe(null)
    expect(alice.peer('bob')?.stream?.getVideoTracks()[0] === (camBob as unknown)).toBe(true)

    await bob.camera(false)
    await settle()
    expect(link.shown.at(-1)).toEqual({ cameras: [], screens: ['bob'] })
    alice.show(stage, null)
    expect(link.shown.at(-1)).toEqual({ cameras: [], screens: [] })
    await alice.camera(false)
    expect(link.sent.at(-1)).toEqual(['camera', null])
  })
})

const linkKeys = (): LinkKeys => {
  const key = { id: 1, instance: new Uint8Array(12), key: {} as CryptoKey }
  const frames = {
    forSender: () => ({ current: () => key, onRotate: () => () => {} }),
    get: () => null,
    onRotate: () => () => {},
  }
  return { forSender: frames.forSender, from: () => frames }
}

describe('sealed and plain links', () => {
  const saved = { Script: g.RTCRtpScriptTransform, Worker: g.Worker }
  beforeEach(() => {
    g.RTCRtpScriptTransform = class {
      constructor(
        public worker: unknown,
        public job: { sframe: string }
      ) {}
    }
    g.Worker = class {
      postMessage() {}
      terminate() {}
    }
  })
  afterEach(() => {
    endFrameWorker()
    g.RTCRtpScriptTransform = saved.Script
    g.Worker = saved.Worker
  })

  type Link = { pc: FakePC; slots: Record<string, FakeTransceiver> }
  const linkOf = (m: RtcManager, user: string) =>
    (m as unknown as { peers: Map<string, Link> }).peers.get(user)
  const sealedTo = (m: RtcManager, user: string) => {
    const link = linkOf(m, user)!
    const ts = Object.values(link.slots)
    return ts.length > 0 && ts.every(t => (t.sender as { transform?: unknown }).transform)
  }

  async function call(links: { alice: CallLinks; bob: CallLinks }) {
    const alice = manager('alice')
    const bob = manager('bob')
    await alice.join('alice', { dmId: 7 }, false, links.alice)
    await bob.join('bob', { dmId: 7 }, false, links.bob)
    alice.sync(['alice', 'bob'])
    bob.sync(['alice', 'bob'])
    await settle()
    return { alice, bob }
  }

  test('a link changing between sealed and plain is made again, and the other side follows', async () => {
    const k = { alice: linkKeys(), bob: linkKeys() }
    const { alice, bob } = await call({
      alice: { keys: k.alice, plain: [], withheld: [] },
      bob: { keys: k.bob, plain: [], withheld: [] },
    })
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(sealedTo(alice, 'bob') && sealedTo(bob, 'alice')).toBe(true)
    const before = { alice: pcOf(alice, 'bob'), bob: pcOf(bob, 'alice') }
    alice.relink({ keys: k.alice, plain: ['bob'], withheld: ['bob'] })
    await settle()
    expect(pcOf(alice, 'bob')).not.toBe(before.alice)
    expect(pcOf(bob, 'alice')).not.toBe(before.bob)
    expect(before.alice?.connectionState).toBe('closed')
    expect(sealedTo(alice, 'bob')).toBe(false)
    expect(sealedTo(bob, 'alice')).toBe(true)
    expect(micTo(alice, 'bob')).toBeNull()
    const made = FakePC.all.length
    bob.relink({ keys: k.bob, plain: ['alice'], withheld: [] })
    await settle()
    expect(sealedTo(bob, 'alice')).toBe(false)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    alice.relink({ keys: k.alice, plain: ['bob'], withheld: [] })
    await settle()
    expect(FakePC.all.length).toBe(made + 2)
    expect(micTo(alice, 'bob')).toBe(local(alice))
    alice.relink({ keys: k.alice, plain: [], withheld: [] })
    bob.relink({ keys: k.bob, plain: [], withheld: [] })
    await settle()
    expect(sealedTo(alice, 'bob') && sealedTo(bob, 'alice')).toBe(true)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(micTo(alice, 'bob')).toBe(local(alice))
    expect(errors).toEqual([])
  })

  test('a call without keys of its own seals with the call’s keys, and one that gets keys seals with those', async () => {
    const { alice, bob } = await call({
      alice: { keys: null, plain: [], withheld: [] },
      bob: { keys: null, plain: [], withheld: [] },
    })
    expect(sealedTo(alice, 'bob') && sealedTo(bob, 'alice')).toBe(true)
    expect(alice.encrypted).toBe(false)
    alice.relink({ keys: linkKeys(), plain: [], withheld: [] })
    bob.relink({ keys: linkKeys(), plain: [], withheld: [] })
    await settle()
    expect(sealedTo(alice, 'bob') && sealedTo(bob, 'alice')).toBe(true)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(alice.encrypted).toBe(true)
  })
})

describe('calls that seal with their own keys', () => {
  const saved = { Script: g.RTCRtpScriptTransform, Worker: g.Worker }
  const canSeal = (on: boolean) => {
    g.RTCRtpScriptTransform = on
      ? class {
          constructor(
            public worker: unknown,
            public job: { sframe: string }
          ) {}
        }
      : undefined
    g.Worker = on
      ? class {
          postMessage() {}
          terminate() {}
        }
      : undefined
  }
  beforeEach(() => canSeal(true))
  afterEach(() => {
    endFrameWorker()
    g.RTCRtpScriptTransform = saved.Script
    g.Worker = saved.Worker
  })

  type Link = { pc: FakePC; slots: Record<string, FakeTransceiver> }
  const linkOf = (m: RtcManager, user: string) =>
    (m as unknown as { peers: Map<string, Link> }).peers.get(user)
  const sealedTo = (m: RtcManager, user: string) => {
    const ts = Object.values(linkOf(m, user)?.slots ?? {})
    return ts.length === 4 && ts.every(t => (t.sender as { transform?: unknown }).transform)
  }
  const plainTo = (m: RtcManager, user: string) => {
    const ts = Object.values(linkOf(m, user)?.slots ?? {})
    return ts.length === 4 && ts.every(t => !(t.sender as { transform?: unknown }).transform)
  }
  const keysFrom = (name: string) => sent.filter(w => w.from === name && w.payload.fk)
  const ownKeys = (m: RtcManager) => (m as unknown as { auto: P2pFrameKeys }).auto

  function holdRotation(m: RtcManager) {
    const keys = ownKeys(m)
    const rotate = keys.rotate.bind(keys)
    let release!: () => void
    const gate = new Promise<void>(done => {
      release = done
    })
    const generations: number[] = []
    keys.rotate = async () => {
      await gate
      const next = await rotate()
      generations.push(next.id)
      return next
    }
    return { release, generations }
  }

  // `sealing`: who runs on a device that seals (the others act as older apps, which send no key).
  async function call(names: string[], sealing: string[] = names, opts = { sync: true }) {
    const ms: RtcManager[] = []
    for (const name of names) {
      const m = manager(name)
      canSeal(sealing.includes(name))
      await m.join(name, { channelId: 5 })
      ms.push(m)
    }
    canSeal(true)
    if (opts.sync) for (const m of ms) m.sync(names)
    await settle()
    return ms
  }

  test('both sides send their key, the side that offers waits for it, and every slot is sealed both ways', async () => {
    const [alice, bob] = await call(['alice', 'bob'])
    expect(keysFrom('alice').length).toBeGreaterThan(0)
    expect(keysFrom('bob').length).toBeGreaterThan(0)
    expect(offersFrom('bob')).toHaveLength(1)
    expect(offersFrom('alice')).toHaveLength(0)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(sealedTo(alice, 'bob') && sealedTo(bob, 'alice')).toBe(true)
    // The first offer came after the key it waited for.
    const first = sent.findIndex(w => w.payload.description?.type === 'offer')
    expect(sent.findIndex(w => w.from === 'alice' && w.payload.fk)).toBeLessThan(first)
    expect(micTo(bob, 'alice')).toBe(local(bob))
    expect(alice.encrypted).toBe(false)
    expect(errors).toEqual([])
  })

  test('an older app that offers gets a plain link at once', async () => {
    // Bob offers (impolite) and sends no key.
    const [alice, bob] = await call(['alice', 'bob'], ['alice'])
    expect(keysFrom('bob')).toEqual([])
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(plainTo(bob, 'alice')).toBe(true)
    expect(micTo(alice, 'bob')).toBe(local(alice))
    expect(errors).toEqual([])
  })

  test('the side that offers waits for an older app, then makes a plain link', async () => {
    // Alice is the older app; Bob offers once the wait for her key ends.
    const [alice, bob] = await call(['alice', 'bob'], ['bob'])
    expect(offersFrom('bob')).toHaveLength(0)
    await advance(HELLO_WAIT_MS, () => false, deliver)
    await settle()
    expect(offersFrom('bob')).toHaveLength(1)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(plainTo(bob, 'alice')).toBe(true)
    expect(micTo(bob, 'alice')).toBe(local(bob))
    expect(errors).toEqual([])
  })

  test('an early key cannot solicit a secret before the other side joins', async () => {
    const [alice, bob] = await call(['alice', 'bob'], undefined, { sync: false })
    alice.sync(['alice', 'bob'])
    await settle()
    expect(keysFrom('alice')).toHaveLength(1)
    expect(keysFrom('bob')).toHaveLength(0)
    expect(pcOf(bob, 'alice')).toBeUndefined()
    bob.sync(['alice', 'bob'])
    await settle()
    expect(keysFrom('bob')).toHaveLength(1)
    expect(connected(alice, 'bob') && connected(bob, 'alice')).toBe(true)
    expect(sealedTo(alice, 'bob') && sealedTo(bob, 'alice')).toBe(true)
  })

  test('overlapping departures and joins reveal only the final key to the remaining participants', async () => {
    const [alice, bob] = await call(['alice', 'bob'])
    const first = keysFrom('bob')[0].payload.fk!
    const { release, generations } = holdRotation(bob)
    const anna = manager('anna')
    await anna.join('anna', { channelId: 5 })
    bob.sync(['bob', 'alice', 'anna'])
    anna.sync(['bob', 'anna'])
    await settle()
    alice.leave()
    bob.sync(['bob', 'anna'])
    // Even a restart from the other side cannot create an empty offer or
    // start the compatibility timeout while the new secret is withheld.
    await bob.onSignal(
      'anna',
      { restart: true, sid: keysFrom('anna')[0].payload.sid },
      { channelId: 5 }
    )
    await settle(HELLO_WAIT_MS + 1)
    expect(keysFrom('bob')).toHaveLength(1)
    expect(offersFrom('bob').filter(w => w.to === 'anna')).toHaveLength(0)
    release()
    await settle()
    expect(generations).toHaveLength(2)
    const after = keysFrom('bob').slice(1)
    expect(after.map(w => w.to)).toEqual(['anna'])
    expect(after[0].payload.fk!.id).toBe(generations[1])
    expect(after[0].payload.fk!.k).not.toBe(first.k)
    expect(connected(bob, 'anna') && connected(anna, 'bob')).toBe(true)
    expect(sealedTo(bob, 'anna') && sealedTo(anna, 'bob')).toBe(true)
    expect(errors).toEqual([])
  })

  test('a delayed reply receives the new secret and negotiates once', async () => {
    const [alice, bob] = await call(['alice', 'bob'], undefined, { sync: false })
    bob.sync(['alice', 'bob'])
    await settle()
    bob.sync(['alice', 'bob', 'anna'])
    await settle()
    const replies = keysFrom('bob').filter(w => w.to === 'alice')
    expect(replies).toHaveLength(2)
    expect(replies[0].payload.fk!.k).not.toBe(replies[1].payload.fk!.k)
    expect(keysFrom('bob').find(w => w.to === 'anna')?.payload.fk).toEqual(replies[1].payload.fk)
    alice.sync(['alice', 'bob'])
    await settle()
    expect(offersFrom('bob').filter(w => w.to === 'alice')).toHaveLength(1)
    expect(sealedTo(bob, 'alice') && sealedTo(alice, 'bob')).toBe(true)
  })

  test('a failed rotation waits to retry before sharing a key or starting the legacy timeout', async () => {
    const [, bob] = await call(['alice', 'bob'])
    const keys = ownKeys(bob)
    const rotate = keys.rotate.bind(keys)
    let attempts = 0
    keys.rotate = async () => {
      if (++attempts === 1) throw new Error('temporary failure')
      return rotate()
    }
    const before = keysFrom('bob')[0].payload.fk!
    bob.sync(['alice', 'bob', 'anna'])
    await settle(4_950)
    expect(attempts).toBe(1)
    expect(keysFrom('bob')).toHaveLength(1)
    expect(offersFrom('bob').filter(w => w.to === 'anna')).toHaveLength(0)
    await settle(100)
    expect(attempts).toBe(2)
    const next = keysFrom('bob').filter(w => w.to === 'anna')
    expect(next).toHaveLength(1)
    expect(next[0].payload.fk!.k).not.toBe(before.k)
    await settle(HELLO_WAIT_MS - 100)
    expect(offersFrom('bob').filter(w => w.to === 'anna')).toHaveLength(0)
    await settle(100)
    expect(offersFrom('bob').filter(w => w.to === 'anna')).toHaveLength(1)
    expect(plainTo(bob, 'anna')).toBe(true)
  })

  test('leaving cancels a rotation retry without reaching into the next call', async () => {
    const [, bob] = await call(['alice', 'bob'])
    let attempts = 0
    ownKeys(bob).rotate = async () => {
      attempts++
      throw new Error('failed')
    }
    bob.sync(['bob', 'anna'])
    await settle()
    await bob.join('bob', { channelId: 6 })
    bob.sync(['bob', 'amy'])
    await settle(6_000)
    expect(attempts).toBe(1)
    expect(keysFrom('bob').map(w => w.to)).toEqual(['alice', 'amy'])
    expect(offersFrom('bob').map(w => w.to)).toEqual(['alice', 'amy'])
    expect(errors).toEqual([])
  })

  test('a replacement session revokes its prior keys before accepting the new hello', async () => {
    const [alice, bob] = await call(['alice', 'bob'])
    const original = ownKeys(alice).own()
    const fromAlice = ownKeys(bob).of(() => 'alice')
    const instance = new Uint8Array(12)
    fromAlice.get(original.id, instance)
    await idle()
    expect(fromAlice.get(original.id, instance)).not.toBeNull()
    const before = keysFrom('bob')[0].payload.fk!
    await alice.join('alice', { channelId: 5 })
    const current = ownKeys(alice).own()
    alice.sync(['alice', 'bob'])
    await settle()
    expect(fromAlice.get(original.id, instance)).toBeNull()
    fromAlice.get(current.id, instance)
    await idle()
    expect(fromAlice.get(current.id, instance)).not.toBeNull()
    expect(keysFrom('bob').at(-1)!.payload.fk!.k).not.toBe(before.k)
    expect(sealedTo(bob, 'alice') && sealedTo(alice, 'bob')).toBe(true)
    expect(connected(bob, 'alice') && connected(alice, 'bob')).toBe(true)
  })

  test('switching to link keys keeps a late rotation private and switching back uses a fresh one', async () => {
    const [, bob] = await call(['alice', 'bob'])
    const { release, generations } = holdRotation(bob)
    bob.sync(['bob', 'anna'])
    bob.relink({ keys: linkKeys(), plain: [], withheld: [] })
    release()
    await settle()
    expect(generations).toHaveLength(1)
    expect(keysFrom('bob').map(w => w.to)).toEqual(['alice'])
    bob.relink({ keys: null, plain: [], withheld: [] })
    await settle()
    expect(generations).toHaveLength(2)
    const messages = keysFrom('bob').filter(w => w.to === 'anna')
    expect(messages).toHaveLength(1)
    expect(messages[0].payload.fk!.id).toBe(generations[1])
  })

  test('someone joining a sealed call gets everyone’s key, and everyone draws a new one', async () => {
    const [alice, bob] = await call(['alice', 'bob'])
    const before = { alice: keysFrom('alice').length, bob: keysFrom('bob').length }
    const carol = manager('carol')
    await carol.join('carol', { channelId: 5 })
    for (const m of [alice, bob, carol]) m.sync(['alice', 'bob', 'carol'])
    await settle(100)
    for (const [m, other] of [
      [alice, 'carol'],
      [bob, 'carol'],
      [carol, 'alice'],
      [carol, 'bob'],
    ] as const)
      expect(sealedTo(m, other)).toBe(true)
    // A new secret each, to the two others.
    expect(keysFrom('alice').filter(w => w.to === 'bob').length).toBeGreaterThan(
      sent.slice(0, before.alice).filter(w => w.to === 'bob').length
    )
    expect(new Set(keysFrom('alice').map(w => w.payload.fk?.id)).size).toBeGreaterThan(1)
    expect(new Set(keysFrom('carol').map(w => w.to))).toEqual(new Set(['alice', 'bob']))
    expect(before.bob).toBeGreaterThan(0)
    expect(errors).toEqual([])
  })

  test('the media server link seals with the call’s keys, and a plain participant keeps its mesh link', async () => {
    const opened: (P2pFrameKeys | undefined)[] = []
    const servers = ['alice', 'bob', 'carol'].map(() => fakeServer(2))
    for (const s of servers) {
      const open = s.plan.open
      s.plan.open = (t, e, seal) => {
        opened.push(seal)
        return open(t, e, seal)
      }
    }
    const ms: RtcManager[] = []
    for (const [i, name] of ['alice', 'bob', 'carol'].entries()) {
      const m = manager(name, { sfu: servers[i].plan })
      canSeal(name !== 'carol')
      await m.join(name, { channelId: 5 })
      ms.push(m)
    }
    canSeal(true)
    for (const m of ms) m.sync(['alice', 'bob', 'carol'])
    await settle()
    await advance(HELLO_WAIT_MS, () => false, deliver)
    await settle()
    const [alice, , carol] = ms
    expect(opened.slice(0, 2).every(k => k instanceof P2pFrameKeys)).toBe(true)
    // Carol, who can't seal, stays off the server; the others reach her on plain mesh links.
    expect(servers[2].links).toHaveLength(0)
    expect(alice.transport()).toBe('hybrid')
    expect(plainTo(alice, 'carol') || plainTo(carol, 'alice')).toBe(true)
    expect(micTo(alice, 'carol')).toBe(local(alice))
  })
})
