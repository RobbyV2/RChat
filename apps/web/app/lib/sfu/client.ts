import { frameConfig, protectReceiver, protectSender } from './e2ee'
import type { FrameKeys, FrameSource } from './keys'
import { isRecord } from '../bytes'
import { jsonObject, jsonOr } from '../schema'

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

// Why a connection to the media server ended: it was left, the server refused or dropped it, or
// its socket closed.
export type SfuEnd = { why: 'left' } | { why: 'refused'; message: string } | { why: 'closed' }

export interface SocketLike {
  send(data: string): void
  close(): void
  onopen: (() => void) | null
  onmessage: ((e: { data: unknown }) => void) | null
  onclose: (() => void) | null
}

export interface SfuDeps {
  // A socket to the media server, signed in: it sends the session's `auth` frame itself.
  socket(): SocketLike
  peer(config: RTCConfiguration): RTCPeerConnection
}

// One server frame, read at the edge: unknown types and fields are ignored.
export type SfuFrame =
  | { type: 'joined'; sid: number; sdp: string }
  | { type: 'offer'; sdp: string }
  | { type: 'answer'; sdp: string }
  | { type: 'peer'; sid: number; user: string | null }
  | { type: 'gone'; sid: number }
  | { type: 'error'; message: string; capacity: boolean }
  | { type: 'left' }

const int = (x: unknown): x is number => typeof x === 'number' && Number.isSafeInteger(x)
const text = (x: unknown): x is string => typeof x === 'string'

export const readSfuFrame = (raw: unknown): SfuFrame | null => {
  const v = typeof raw === 'string' ? jsonOr(raw, jsonObject, null) : null
  if (!v) return null
  switch (v.type) {
    case 'joined':
      return int(v.sid) && text(v.sdp) ? { type: 'joined', sid: v.sid, sdp: v.sdp } : null
    case 'offer':
    case 'answer':
      return text(v.sdp) ? { type: v.type, sdp: v.sdp } : null
    case 'peer':
      return int(v.sid) && (v.user === null || text(v.user))
        ? { type: 'peer', sid: v.sid, user: v.user }
        : null
    case 'gone':
      return int(v.sid) ? { type: 'gone', sid: v.sid } : null
    case 'error':
      return text(v.message)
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
  private ws: SocketLike | null = null
  private pc: RTCPeerConnection | null = null
  private keys: SfuKeys | undefined
  private steps: Promise<void> = Promise.resolve()
  private owned: MediaStreamTrack[] = []
  private trackCbs: ((from: string, t: MediaStreamTrack) => void)[] = []
  private peerCbs: ((sid: string, user: string | null) => void)[] = []
  private goneCbs: ((sid: string) => void)[] = []
  private endCbs: ((end: SfuEnd) => void)[] = []
  private joined: { done: () => void; fail: (e: Error) => void } | null = null
  private ended = false
  private audio: RTCRtpTransceiver | null = null
  sid: string | null = null

  constructor(
    private deps: SfuDeps,
    private config: RTCConfiguration = {}
  ) {}

  onTrack(cb: (from: string, t: MediaStreamTrack) => void) {
    this.trackCbs.push(cb)
  }

  onPeer(cb: (sid: string, user: string | null) => void) {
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
    this.keys = keys
    const pc = this.deps.peer({
      ...this.config,
      ...(keys ? frameConfig() : {}),
      bundlePolicy: 'max-bundle',
    })
    this.pc = pc
    this.audio = pc.addTransceiver('audio', { direction: 'sendonly' })
    // Chromium runs a sender's transform only when it is there before the first negotiation.
    if (keys)
      try {
        protectSender(this.audio.sender, keys.forSender('audio'))
      } catch (e) {
        pc.close()
        this.pc = null
        return Promise.reject(e instanceof Error ? e : new Error(String(e)))
      }
    pc.ontrack = e => {
      const from = e.streams[0]?.id
      const keys = this.keys
      if (keys) protectReceiver(e.receiver, (from && keys.from?.(from)) || keys)
      if (from) for (const cb of this.trackCbs) cb(from, e.track)
    }
    pc.onconnectionstatechange = () => {
      if (pc.connectionState === 'failed') this.end({ why: 'closed' })
    }
    const ws = this.deps.socket()
    this.ws = ws
    const joined = new Promise<void>((done, fail) => (this.joined = { done, fail }))
    ws.onopen = () => {
      this.step(async () => {
        await pc.setLocalDescription(await pc.createOffer())
        const sdp = pc.localDescription?.sdp
        if (!sdp) throw new Error('No offer')
        ws.send(JSON.stringify({ type: 'join', target, sdp }))
      })
    }
    ws.onmessage = e => {
      const frame = readSfuFrame(e.data)
      if (frame) this.frame(frame)
    }
    ws.onclose = () => this.end({ why: 'closed' })
    return joined
  }

  // Sends `track` through the server, sealed when the call has keys (its sender was guarded at
  // join); the client owns it from now on and stops it on leave.
  async publish(track: MediaStreamTrack, source: FrameSource = 'audio'): Promise<RTCRtpSender> {
    const t = this.audio
    if (!t || source !== 'audio' || track.kind !== 'audio') throw new Error('Not an audio track')
    this.owned.push(track)
    await t.sender.replaceTrack(track)
    return t.sender
  }

  // The stats of the connection to the server; null before it is up.
  async stats(): Promise<Iterable<unknown> | null> {
    const report = await this.pc?.getStats()
    return report ? [...report.values()] : null
  }

  leave() {
    if (this.ended) return
    try {
      this.ws?.send(JSON.stringify({ type: 'leave' }))
    } catch {
      // Already closed.
    }
    this.end({ why: 'left' })
  }

  private step(fn: () => Promise<void>) {
    this.steps = this.steps.then(fn).catch(() => this.end({ why: 'closed' }))
  }

  private frame(f: SfuFrame) {
    const { pc, ws } = this
    if (!pc || !ws || this.ended) return
    switch (f.type) {
      case 'joined':
        this.sid = String(f.sid)
        this.step(async () => {
          await pc.setRemoteDescription({ type: 'answer', sdp: f.sdp })
          this.joined?.done()
          this.joined = null
        })
        return
      case 'offer':
        this.step(async () => {
          await pc.setRemoteDescription({ type: 'offer', sdp: f.sdp })
          await pc.setLocalDescription(await pc.createAnswer())
          const sdp = pc.localDescription?.sdp
          if (sdp) ws.send(JSON.stringify({ type: 'answer', sdp }))
        })
        return
      case 'answer':
        this.step(() => pc.setRemoteDescription({ type: 'answer', sdp: f.sdp }))
        return
      case 'peer':
        for (const cb of this.peerCbs) cb(String(f.sid), f.user)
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
    for (const t of this.owned) t.stop()
    this.owned = []
    for (const t of this.pc?.getReceivers() ?? []) t.track.stop()
    this.pc?.close()
    if (this.ws) {
      this.ws.onclose = null
      this.ws.onmessage = null
      this.ws.close()
    }
    for (const cb of this.endCbs) cb(end)
  }
}

// What a call needs from the media server: join with the microphone, and leave.
export interface SfuLink {
  join(mic: MediaStreamTrack): Promise<void>
  leave(): void
  // Names tracks whose participant became known since they arrived.
  refresh?(): void
  // The stats of the connection to the server; null before it is up.
  stats?(): Promise<Iterable<unknown> | null>
}

// What the media server tells a call: someone's microphone arrived or left, or the server is gone.
export interface SfuEvents {
  track(user: string, t: MediaStreamTrack): void
  gone(user: string): void
  ended(): void
}

export interface SfuLinkOptions {
  keys?: SfuKeys
  userOf?: (sid: string) => string | null
}

// A call's link through `client`: tracks are named by the participant's `sid`, which `peer`
// frames (or `userOf`, for calls whose server names nobody) turn into the call's user names.
export function sfuLink(
  client: SfuClient,
  target: P2pSfuTarget,
  events: SfuEvents,
  opts: SfuLinkOptions & { keys: SfuKeys }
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
  const waiting = new Map<string, MediaStreamTrack>()
  const named = (sid: string) => users.get(sid) ?? opts.userOf?.(sid) ?? null
  client.onPeer((sid, user) => {
    if (user === null) return
    users.set(sid, user)
    const t = waiting.get(sid)
    if (t) {
      waiting.delete(sid)
      events.track(user, t)
    }
  })
  client.onTrack((sid, t) => {
    const user = named(sid)
    if (user) events.track(user, t)
    else waiting.set(sid, t)
  })
  client.onGone(sid => {
    waiting.delete(sid)
    const user = named(sid)
    users.delete(sid)
    if (user) events.gone(user)
  })
  client.onEnd(end => {
    if (end.why !== 'left') events.ended()
  })
  return {
    join: async mic => {
      if (target.kind === 'p2p') {
        if (!opts.keys) throw new Error('A P2P call seals its frames')
        await client.join(target, opts.keys)
      } else await client.join(target, opts.keys)
      await client.publish(mic, 'audio')
    },
    leave: () => client.leave(),
    stats: () => client.stats(),
    refresh: () => {
      for (const [sid, t] of waiting) {
        const user = named(sid)
        if (!user) continue
        waiting.delete(sid)
        events.track(user, t)
      }
    },
  }
}
