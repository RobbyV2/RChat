import type { CallClaim, ClaimMedia } from '../client/calls'
import { voiceChannelFull, voiceLimitReached } from '../voice_capacity'
import { isRecord } from '../bytes'
import { declaredHosts } from '../relays'
import type { MediaSelection } from '../negotiation'
import type { RtcTarget, Signaler } from '../rtc'
import type { RtcPayload } from '../types'
import { b64u, bytesOf, hasKeys, randomBytes } from './canonical'
import type { Message } from './frames'
import { LOCAL, type Local } from './limits'
import { isKeyId, signTagged, verifyTagged, type Cert } from './keys'
import type { Clock, Session } from './session'
import { isRoomId, readPayload } from './signal'
import { isShortId } from './state'
import { badSignature, readAs, struck, type Read, unentitled } from './strike'
import { isP2pKeyId, P2pFrameKeys, P2P_SECRET_BYTES } from '../sfu/p2p_keys'
import {
  GuestRoster,
  guestIdOf,
  guestVoiceName,
  readGuestFrame,
  rtcGuest,
  type GuestFrame,
} from './voice_guests'

// Voice channels of P2P servers: a full mesh, like instance
// voice. Who is in a channel travels in `gvoice {room, ch, on, n, dk, sig}` frames, signed by the
// device the participant is in voice on (one of its devices in the room), so a frame passed on
// can't be forged or changed. They are sent to every session with a member of the room who may
// view the channel and refreshed every `refreshMs`. Every frame that changes what we know goes on
// over the room's links (with `ik`, whose state it is), so participants any number of links apart
// find each other: each state crosses each link once (its stamp `n`), at most one per member
// every `gapMs` (the latest goes when the gap is over) and `linkPerSec` frames a link. Someone
// not heard of for `ttlMs` is gone; `n` orders one member's frames, so a late copy never undoes a
// newer one. The media runs through rtc.ts, negotiated in `gvrtc {to, target, payload}` frames
// over the session with the participant's voice device; those sessions are kept outside the
// rooms' link budget. Not DAG events: they are never stored. Unknown fields are ignored;
// malformed known ones strike.
//
// Someone who joins a channel hears back, from each member it told, whom that member knows in
// it, and a session that comes up with a participant hears the same. What a participant says on
// its own session beats anything passed on about it. Once we have a session with its voice
// device, passed-on frames about it no longer count: a claim it doesn't confirm within
// `confirmMs` is dropped and ignored for `ttlMs`. At most `keepMax` participants hold sessions
// outside the budget.
//
// A frame may carry `aud {m, d, sig}`: the participant's mic (`m`) or sound (`d`) is off, signed
// apart from the frame under its own tag and bound to its stamp, so peers that don't know it still
// verify the frame and a relay can't move it onto a newer one. A malformed one is dropped alone; a
// bad signature strikes. It goes on with the frame as it came.
//
// A frame may carry `vid {c, s, sig}` the same way: the participant's camera (`c`) is on or it
// shares its screen (`s`), for members who see the channel without being in it.
//
// A frame may also carry `sfu {host, rid?, sid?, sig}`: the participant can take its call media
// through the media server of its instance `host`, in the call `rid` there (random per call,
// shared only here), as `sid` once joined; signed like `aud`. Participants on the same instance
// meet there above the call's threshold, every frame sealed under keys the instance never sees:
// each sends its own secret to each of them in `gvkey {room, ch, id, k}` over their voice
// session, and draws a new one when one of them joins or leaves. Everyone else stays on the mesh.

export const VOICE = {
  // The usual roster bound and the number of existing participants a newcomer is told at once.
  listMax: 64,
}

// With limits.ts `voice`.
export type VoiceLimits = typeof VOICE & Local['voice']

type Fit = Pick<VoiceLimits, 'fitAudio' | 'fitVideo'>

// Past `fitAudio` in a channel (`fitVideo` with a camera or a screen share on), the channel and
// the voice panel say how far a mesh goes.
export const voiceNotice = (fit: Fit) =>
  `Voice in P2P servers is peer-to-peer. It works best with up to ${fit.fitAudio} people (${fit.fitVideo} with video).`

export const pastFit = (count: number, video: boolean, fit: Fit = LOCAL.voice) =>
  count > (video ? fit.fitVideo : fit.fitAudio)

export const NO_VOICE = "You can't join this voice channel."
export const RELAY_DENIED_TEXT = 'Relay not allowed. Not connected to'

// What a participant says about its own mic (`m`) and sound (`d`) when either is off, with its
// device's signature over audioBody.
export interface VoiceAudio {
  m?: true
  d?: true
  sig: string
}

// What a participant says about its own camera (`c`) and screen share (`s`) when either is on,
// with its device's signature over videoBody.
export interface VoiceVideo {
  c?: true
  s?: true
  sig: string
}

export interface VoiceFrame {
  t: 'gvoice'
  room: string
  ch: string
  on: boolean
  n: number
  // A camera or a screen share is on.
  video?: boolean
  // The relay hosts the participant may connect through (relays.ts).
  relays?: string[]
  // Passed on: whose state it is (absent: the sender's own).
  ik?: string
  // The participant's device and its signature over voiceBody.
  dk: string
  sig: string
  aud?: VoiceAudio
  vid?: VoiceVideo
  // A stable start stamp, signed separately so an older relay can still verify the base frame.
  seat?: VoiceSeat
  sfu?: VoiceSfu
}

export interface VoiceSfu {
  host: string
  rid?: string
  sid?: number
  sig: string
}

// One participant's frame secret for a call through the media server.
export interface VoiceKey {
  t: 'gvkey'
  room: string
  ch: string
  id: number
  k: string
}

interface VoiceSeat {
  joined: number
  sig: string
}

export const SEAT_TAG = 'rchat-p2p-voice-seat1\0'
export const seatBody = (
  f: { room: string; ch: string; n: number },
  ik: string,
  joined: number
) => ({ room: f.room, ch: f.ch, n: f.n, ik, joined })

export const VOICE_TAG = 'rchat-p2p-voice1\0'
export const AUDIO_TAG = 'rchat-p2p-voice-audio1\0'
export const SFU_TAG = 'rchat-p2p-voice-sfu1\0'
export const VIDEO_TAG = 'rchat-p2p-voice-video1\0'

// What a participant signs: its state, whoever passes it on. The body is a fixed projection of
// the known fields: a field signed in a later version needs a new tag (or frame type), because
// peers of this version would rebuild the smaller body, fail to verify it and strike, and
// relayers drop unknown fields.
export const voiceBody = (
  f: { room: string; ch: string; on: boolean; n: number; video?: boolean; relays?: string[] },
  ik: string
) => ({
  room: f.room,
  ch: f.ch,
  on: f.on,
  n: f.n,
  video: f.video === true,
  relays: f.relays ?? [],
  ik,
})

// What a participant signs about its audio, bound to the frame's stamp.
export const audioBody = (
  f: { room: string; ch: string; n: number; aud?: { m?: true; d?: true } },
  ik: string
) => ({
  room: f.room,
  ch: f.ch,
  n: f.n,
  ik,
  m: f.aud?.m === true,
  d: f.aud?.d === true,
})

// What a participant signs about its camera and screen share, bound to the frame's stamp.
export const videoBody = (
  f: { room: string; ch: string; n: number; vid?: { c?: true; s?: true } },
  ik: string
) => ({
  room: f.room,
  ch: f.ch,
  n: f.n,
  ik,
  c: f.vid?.c === true,
  s: f.vid?.s === true,
})

// What a participant signs about the media server it can use, bound to the frame's stamp.
export const sfuBody = (
  f: { room: string; ch: string; n: number },
  ik: string,
  a: { host: string; rid?: string; sid?: number }
) => ({ room: f.room, ch: f.ch, n: f.n, ik, host: a.host, rid: a.rid ?? null, sid: a.sid ?? null })

const isSig = (x: unknown): x is string => typeof x === 'string' && bytesOf(x, 64) !== null

const HOST_MAX = 255
const isHost = (x: unknown): x is string =>
  typeof x === 'string' && x.length > 0 && x.length <= HOST_MAX && /^[a-z0-9.:[\]-]+$/.test(x)

const isRid = (x: unknown): x is string => bytesOf(x, 32) !== null

// `sfu`, or null when it is malformed (the frame stands without it).
export const readVoiceSfu = (x: unknown): VoiceSfu | null => {
  if (!isRecord(x) || !isHost(x.host) || !isSig(x.sig)) return null
  const { host, rid, sid, sig } = x
  if (rid !== undefined && !isRid(rid)) return null
  if (sid !== undefined && !(Number.isSafeInteger(sid) && (sid as number) > 0)) return null
  return {
    host,
    ...(rid !== undefined ? { rid } : {}),
    ...(sid !== undefined ? { sid: sid as number } : {}),
    sig,
  }
}

export const readVoiceKey = (x: unknown): Read<VoiceKey> => {
  if (!isRecord(x) || !hasKeys(x, ['t', 'room', 'ch', 'id', 'k'])) return struck('gvkey')
  const { t, room, ch, id, k } = x
  if (t !== 'gvkey' || !isRoomId(room)) return struck('room')
  if (!isShortId(ch)) return struck('ch')
  if (!isP2pKeyId(id)) return struck('id')
  if (typeof k !== 'string' || bytesOf(k, P2P_SECRET_BYTES) === null) return struck('k')
  return readAs({ t, room, ch, id, k })
}

const optionalFlag = (x: unknown) => x === undefined || typeof x === 'boolean'

// `aud`, or null when it is malformed (the frame stands without it).
export const readVoiceAudio = (x: unknown): VoiceAudio | null => {
  if (!isRecord(x) || !isSig(x.sig) || !optionalFlag(x.m) || !optionalFlag(x.d)) return null
  return { ...(x.m === true ? { m: true } : {}), ...(x.d === true ? { d: true } : {}), sig: x.sig }
}

// `vid`, or null when it is malformed (the frame stands without it).
export const readVoiceVideo = (x: unknown): VoiceVideo | null => {
  if (!isRecord(x) || !isSig(x.sig) || !optionalFlag(x.c) || !optionalFlag(x.s)) return null
  return { ...(x.c === true ? { c: true } : {}), ...(x.s === true ? { s: true } : {}), sig: x.sig }
}

export interface VoiceRtcFrame {
  t: 'gvrtc'
  to: string
  target: { p2pRoom: string; ch: string }
  payload: RtcPayload
  // For guest `g`, between a member and the bridge that seats it.
  g?: string
}

export const readVoiceFrame = (x: unknown): Read<VoiceFrame> => {
  if (!isRecord(x) || !hasKeys(x, ['t', 'room', 'ch', 'on', 'n', 'dk', 'sig']))
    return struck('gvoice')
  const { t, room, ch, on, n, video, relays, ik, dk, sig, aud, vid, seat, sfu } = x
  if (t !== 'gvoice' || !isRoomId(room)) return struck('room')
  if (!isShortId(ch)) return struck('ch')
  if (typeof on !== 'boolean') return struck('on')
  if (!isKeyId(dk)) return struck('dk')
  if (!isSig(sig)) return struck('sig')
  if (!Number.isSafeInteger(n) || (n as number) < 0) return struck('n')
  if (video !== undefined && typeof video !== 'boolean') return struck('video')
  if (ik !== undefined && !isKeyId(ik)) return struck('ik')
  const hosts = declaredHosts(relays)
  if (hosts === null) return struck('relays')
  const audio = aud === undefined ? null : readVoiceAudio(aud)
  const shown = vid === undefined || !on ? null : readVoiceVideo(vid)
  const advert = sfu === undefined || !on ? null : readVoiceSfu(sfu)
  const joined = isRecord(seat) ? seat.joined : undefined
  const ticket =
    on &&
    isRecord(seat) &&
    isSig(seat.sig) &&
    typeof joined === 'number' &&
    Number.isSafeInteger(joined) &&
    joined >= 0 &&
    joined <= (n as number)
      ? { joined, sig: seat.sig }
      : null
  return readAs({
    t,
    room,
    ch,
    on,
    n: n as number,
    ...(video === true ? { video: true } : {}),
    ...(hosts.length ? { relays: hosts } : {}),
    ...(ik !== undefined ? { ik } : {}),
    dk,
    sig,
    ...(ticket ? { seat: ticket } : {}),
    ...(audio ? { aud: audio } : {}),
    ...(shown ? { vid: shown } : {}),
    ...(advert ? { sfu: advert } : {}),
  })
}

// `gvrefuse {room, ch, relays}`: we don't connect through these relays of yours, so the other
// side stops trying (as a denied contact call ends on both sides).
export interface VoiceRefuse {
  t: 'gvrefuse'
  room: string
  ch: string
  relays: string[]
}

export const readVoiceRefuse = (x: unknown): Read<VoiceRefuse> => {
  if (!isRecord(x) || !hasKeys(x, ['t', 'room', 'ch', 'relays'])) return struck('gvrefuse')
  const { t, room, ch, relays } = x
  if (t !== 'gvrefuse' || !isRoomId(room)) return struck('room')
  if (!isShortId(ch)) return struck('ch')
  if (!Array.isArray(relays)) return struck('relays')
  const hosts = declaredHosts(relays)
  if (hosts === null) return struck('relays')
  return readAs({ t, room, ch, relays: hosts })
}

export const readVoiceRtc = (x: unknown): Read<VoiceRtcFrame> => {
  if (!isRecord(x) || !hasKeys(x, ['t', 'to', 'target', 'payload'])) return struck('gvrtc')
  const { t, to, target, payload } = x
  if (t !== 'gvrtc' || !isKeyId(to)) return struck('to')
  if (!isRecord(target) || !isRoomId(target.p2pRoom) || !isShortId(target.ch))
    return struck('target')
  const p = readPayload(payload)
  return p
    ? readAs({ t, to, target: { p2pRoom: target.p2pRoom, ch: target.ch }, payload: p })
    : struck('payload')
}

export interface VoiceState {
  ch: string
  on: boolean
  n: number
  // When we last heard of it, and since when they are in this channel (our clock).
  at: number
  since: number
  // Across refreshes, even when a legacy relay omits the participant's signed start stamp.
  joined: number
  seat: VoiceSeat | null
  video: boolean
  relays: string[]
  // Heard from them on their own session.
  direct: boolean
  // Their signature, passed on with it, and what they said about their audio.
  dk: string
  sig: string
  aud: VoiceAudio | null
  vid: VoiceVideo | null
  sfu: VoiceSfu | null
}

// Who is in which voice channel of each room, as far as we heard.
export class VoiceRoster {
  private rooms = new Map<string, Map<string, VoiceState>>()
  // The newest stamp seen of each member, kept past expiry, so an old frame never comes back.
  private high = new Map<string, Map<string, { n: number; direct?: { dk: string; n: number } }>>()

  constructor(private ttl: number) {}

  // Takes a frame about `ik` (`direct`: from them): true when it changed what we had. Their own
  // word beats a passed-on one; a passed-on one never replaces it while it is fresh.
  apply(
    room: string,
    ik: string,
    f: {
      ch: string
      on: boolean
      n: number
      video?: boolean
      relays?: string[]
      dk?: string
      sig?: string
      aud?: VoiceAudio
      vid?: VoiceVideo
      seat?: VoiceSeat
      sfu?: VoiceSfu
    },
    now: number,
    direct: boolean,
    skew = 0,
    observedStart = now
  ) {
    let map = this.rooms.get(room)
    const cur = map?.get(ik)
    const fresh = !!cur && now - cur.at <= this.ttl
    if (fresh && cur.on && !f.on && (f.ch !== cur.ch || (f.dk && cur.dk && f.dk !== cur.dk)))
      return false
    let high = this.high.get(room)
    const previous = high?.get(ik)
    if (direct && f.dk && previous?.direct?.dk === f.dk && f.n <= previous.direct.n) return false
    if (cur && direct && cur.direct && f.n <= cur.n) return false
    if (cur && !direct && ((cur.direct && fresh) || f.n <= cur.n)) return false
    if (!direct && f.n <= (previous?.n ?? -1)) return false
    if (!map) {
      map = new Map()
      this.rooms.set(room, map)
    }
    if (!high) {
      high = new Map()
      this.high.set(room, high)
    }
    high.set(ik, {
      n: Math.max(previous?.n ?? -1, f.n),
      direct: direct && f.dk ? { dk: f.dk, n: f.n } : previous?.direct,
    })
    const stays = cur?.on && cur.ch === f.ch && now - cur.at <= this.ttl
    const start = f.seat?.joined
    const recent = start !== undefined && start >= now - this.ttl - skew && start <= now + skew
    map.set(ik, {
      ch: f.ch,
      on: f.on,
      n: f.n,
      at: now,
      since: stays ? cur.since : now,
      joined: stays ? cur.joined : recent ? start : observedStart,
      seat: f.seat ?? null,
      video: f.video === true,
      relays: f.relays ?? [],
      direct,
      dk: f.dk ?? '',
      sig: f.sig ?? '',
      aud: f.aud ?? null,
      vid: f.vid ?? null,
      sfu: f.sfu ?? null,
    })
    return true
  }

  // Forgets what we haven't heard of within the time to live; the rooms someone left that way.
  prune(now: number): string[] {
    const out: string[] = []
    for (const [room, map] of this.rooms) {
      let gone = false
      for (const [ik, s] of map)
        if (now - s.at > this.ttl) {
          map.delete(ik)
          if (s.on) gone = true
        }
      if (!map.size) this.rooms.delete(room)
      if (gone) out.push(room)
    }
    return out
  }

  state(room: string, ik: string, now: number): VoiceState | null {
    const s = this.rooms.get(room)?.get(ik)
    return s && s.on && now - s.at <= this.ttl ? s : null
  }

  *inChannel(room: string, ch: string, now: number) {
    for (const entry of this.rooms.get(room) ?? []) {
      const s = entry[1]
      if (s.on && s.ch === ch && now - s.at <= this.ttl) yield entry
    }
  }

  count(room: string, ch: string, now: number) {
    let count = 0
    for (const s of this.rooms.get(room)?.values() ?? [])
      if (s.on && s.ch === ch && now - s.at <= this.ttl) count++
    return count
  }

  private ordered(states: [string, VoiceState][]) {
    return states.sort(([a, x], [b, y]) => x.since - y.since || (a < b ? -1 : 1)).map(([ik]) => ik)
  }

  in(room: string, ch: string, now: number): string[] {
    return this.ordered([...this.inChannel(room, ch, now)])
  }

  // Everyone in a voice channel of the room, by channel.
  channels(room: string, now: number): Map<string, string[]> {
    const byChannel = new Map<string, [string, VoiceState][]>()
    for (const [ik, s] of this.rooms.get(room) ?? []) {
      if (!s.on || now - s.at > this.ttl) continue
      const list = byChannel.get(s.ch)
      if (list) list.push([ik, s])
      else byChannel.set(s.ch, [[ik, s]])
    }
    return new Map([...byChannel].map(([ch, list]) => [ch, this.ordered(list)]))
  }

  // What they said themselves no longer outranks what is passed on (their session went).
  demote(room: string, ik: string) {
    const s = this.rooms.get(room)?.get(ik)
    if (s) s.direct = false
  }

  roomsOf(ik: string): string[] {
    return [...this.rooms].filter(([, map]) => map.has(ik)).map(([room]) => room)
  }

  // A member left the room (`gone`: or may no longer be in its voice), or we did.
  forget(room: string, ik?: string, gone = false) {
    if (ik === undefined) {
      this.rooms.delete(room)
      this.high.delete(room)
      return
    }
    this.rooms.get(room)?.delete(ik)
    if (gone) this.high.get(room)?.delete(ik)
  }
}

export interface VoiceMedia {
  join(me: string, target: RtcTarget, muted: boolean): Promise<void>
  sync(users: string[], replaced?: ReadonlySet<string>): void
  setMediaChoices(choices: MediaSelection): void
  leave(): void
  onSignal(from: string, payload: RtcPayload, scope: { p2pRoom: string; ch: string }): Promise<void>
  // What a participant's frame says about its mic, for media that hasn't heard it from them.
  noteMuted?(user: string, muted: boolean): void
}

export interface VoicePlan {
  config: RTCConfiguration
  // Our TURN hosts the others are told about.
  declared: string[]
  // Relayed candidates only: nobody's relay sees our address, so nobody is asked about.
  hidesIp: boolean
}

export interface VoiceUser {
  ik: string
  video: boolean
  // What they said they show, where the channel lets them: a camera, a screen share.
  camera?: true
  screen?: true
  muted: boolean
  deafened: boolean
  // Holds no Speak in the channel: nobody plays their audio.
  silenced?: true
  // Holds no Video in the channel: nobody shows their camera or screen.
  unseen?: true
  // A guest the room's moderators or its instance muted for everyone.
  hushed?: true
}

const NO_AUDIO = { muted: false, deafened: false }

// What a member may send in a voice channel.
export interface VoiceRights {
  speak: boolean
  video: boolean
}
const EVERY_RIGHT: VoiceRights = { speak: true, video: true }

export interface VoiceDeps {
  clock: Clock
  me: () => string
  // Ready sessions with members of the room, and those that are links of the room.
  sessions: (room: string) => Session[]
  links: (room: string) => Session[]
  sessionsOf: (ik: string) => Session[]
  // A joined member of a room we are joined in.
  member: (room: string, ik: string) => boolean
  // A live voice channel of the room, and a device of a member in it.
  isVoice: (room: string, ch: string) => boolean
  device: (room: string, ik: string, dk: string) => boolean
  // Our device key, to sign our state with.
  signer: () => { dk: string; sk: Uint8Array } | null
  // What we say about our own mic and sound.
  audio: () => { muted: boolean; deafened: boolean }
  // A member who may be in the channel.
  allowed: (room: string, ch: string, ik: string) => boolean | Promise<boolean>
  userLimit?: (room: string, ch: string) => number
  bypassLimit?: (room: string, ch: string, ik: string) => boolean
  onFull?: () => void
  // Camera and screen sharing in the channel, including this device's site settings.
  mediaChoices?: (room: string, ch: string) => MediaSelection
  // Whether a member's audio and video count there (default: both).
  rights?: (room: string, ch: string, ik: string) => VoiceRights
  certs: (ik: string) => { ik: string; certs: Cert[] } | null
  // Whether a guest bridge `via` seats in a channel is in it for us (null: not), and whether its
  // audio counts there.
  // `muted`: a moderator muted it.
  guest?: (
    room: string,
    ch: string,
    via: string,
    g: string
  ) => { speak: boolean; muted?: boolean } | null
  onChange: (room: string) => void
  // Dials participants we have no session with.
  wake?: () => void
  // The instance whose media server this device can take call media through (its host), or null.
  sfu?: () => string | null
  limits?: Partial<VoiceLimits>
}

interface Relayed {
  at: number
  n: number
  key: string
  due: { f: VoiceFrame; from: Session } | null
  timer: unknown
}

const stateKey = (f: VoiceFrame) =>
  `${f.dk}\n${f.ch}\n${f.on}\n${f.video === true}\n${(f.relays ?? []).join()}\n${f.aud?.m === true}\n${f.aud?.d === true}\n${f.sfu?.host}\n${f.sfu?.rid}\n${f.sfu?.sid}\n${f.vid?.c === true}\n${f.vid?.s === true}`

// A call through the media server of our instance `host`: the call there (`rid`), our id in it
// once joined, the frame keys, the participants on the same instance holding our current secret
// (and the id each was sent), and secrets that came before their sender's state.
interface SfuCall {
  host: string
  keys: P2pFrameKeys
  rid: string | null
  sid: number | null
  // One signed voice device per identity. Two devices of the same identity
  // must never share a delivery record or a receiving key.
  peers: Map<string, string>
  publishers: Map<string, string | null>
  sent: Map<string, { id: number; session: Session }>
  rotating: boolean
  again: boolean
  early: Map<string, { id: number; k: Uint8Array; dk: string }>
}

interface Mine {
  claim?: CallClaim | null
  room: string
  ch: string
  video: boolean
  // Our camera is on; we share our screen.
  camera: boolean
  screen: boolean
  plan: VoicePlan
  since: number
  // Our own start stamp, and the already occupied seats first seen at entry or a limit decrease.
  joined: number
  limit: number
  incumbents: Map<string, number>
  seated: Map<string, number>
  crowded: boolean
  timer: unknown
  // What our last frame to everyone said about our audio, when a frame for a change of it last
  // went, and the change waiting for the gap.
  said: { muted: boolean; deafened: boolean }
  audioAt: number
  audioTimer: unknown
  sfu: SfuCall | null
}

export class Voice implements Signaler {
  readonly limits: VoiceLimits
  readonly roster: VoiceRoster
  media: VoiceMedia | null = null
  claim?: ClaimMedia
  // Asks about a participant's relays; the host denied, or null.
  consent: (hosts: string[], ik: string) => Promise<string | null> = () => Promise.resolve(null)
  // A participant left out because their relay wasn't allowed.
  denied: (ik: string) => void = () => {}
  private mine: Mine | null = null
  private joining = 0
  // We said goodbye (the page may be going away) and haven't been used since.
  private away = false
  private n = 0
  // Per participant, the relay list allowed or denied, and who is being asked about.
  private ok = new Map<string, string>()
  private no = new Map<string, string>()
  // Participants who refused our relays.
  private refusedBy = new Set<string>()
  private asking = new Set<string>()
  private synced = new Map<string, string>()
  private lost = new Map<string, unknown>()
  // Members whose passed-on state we ignore until then (they didn't confirm it).
  private refuted = new Map<string, number>()
  private rate = new WeakMap<Session, { tokens: number; at: number }>()
  private out = new WeakMap<Session, { sec: number; n: number }>()
  // What we last passed on about each member (and the latest waiting for the gap), and when we
  // last told a newcomer whom we know.
  private relayed = new Map<string, Relayed>()
  private told = new Map<string, number>()
  private timer: unknown = null
  private fns = new Set<() => void>()
  // Guests that bridges seat in the rooms' voice channels.
  readonly guests: GuestRoster
  // On a bridge: the channels it seats guests in, whose participants it keeps sessions with, and
  // what a participant negotiates with one of those guests.
  hosting: () => { room: string; ch: string }[] = () => []
  onGuestSignal:
    ((room: string, ch: string, g: string, from: string, payload: RtcPayload) => void) | null = null

  constructor(private deps: VoiceDeps) {
    this.limits = { ...VOICE, ...LOCAL.voice, ...deps.limits }
    this.roster = new VoiceRoster(this.limits.ttlMs)
    this.guests = new GuestRoster(this.limits.ttlMs)
  }

  start() {
    this.stop()
    const run = () => {
      this.tick()
      this.timer = this.deps.clock.set(run, this.limits.tickMs)
    }
    this.timer = this.deps.clock.set(run, this.limits.tickMs)
  }

  stop() {
    if (this.timer !== null) this.deps.clock.clear(this.timer)
    this.timer = null
  }

  onChange(fn: () => void) {
    this.fns.add(fn)
    return () => void this.fns.delete(fn)
  }

  private changed() {
    for (const fn of this.fns) fn()
  }

  // The channel we are in.
  current(): { room: string; ch: string } | null {
    const m = this.mine
    return m ? { room: m.room, ch: m.ch } : null
  }

  // What `ik` may send in a voice channel of the room.
  rights(room: string, ch: string, ik: string): VoiceRights {
    return this.deps.rights?.(room, ch, ik) ?? EVERY_RIGHT
  }

  // What we may send in the channel we are in.
  mediaChoices(room: string, ch: string): MediaSelection {
    return this.deps.mediaChoices?.(room, ch) ?? { cameraAllowed: true, screenAllowed: true }
  }

  refreshMedia(room?: string) {
    const m = this.mine
    if (m && (room === undefined || m.room === room)) {
      this.media?.setMediaChoices(this.mediaChoices(m.room, m.ch))
      // A call only advertises the instance it joined with. Removing that
      // capability retires its keys, even in an otherwise quiet channel.
      if (m.sfu && m.sfu.host !== this.deps.sfu?.()) this.withdraw(m, m.sfu)
    }
  }

  myRights(): VoiceRights {
    const m = this.mine
    return m ? this.rights(m.room, m.ch, this.deps.me()) : EVERY_RIGHT
  }

  config(): RTCConfiguration {
    return this.mine?.plan.config ?? { iceServers: [], iceTransportPolicy: 'relay' }
  }

  // ----- Sessions -----

  attach(s: Session) {
    s.on('gvoice', m => this.onFrame(m, s))
    s.on('gvrtc', m => this.onRtc(m, s))
    s.on('gvrefuse', m => this.onRefuse(m, s))
    s.on('gvguest', m => this.onGuest(m, s))
    s.on('gvkey', m => this.onKey(m, s))
    s.onClose(() => this.closed(s))
  }

  // A session came up: someone in our channel hears our state from us, and whom we hear in it,
  // so a newcomer learns the whole call from any one of us. What was passed on about them they
  // confirm on this session, or it goes.
  ready(s: Session) {
    const ik = s.remote?.ik
    if (ik) this.deps.clock.set(() => this.confirm(s, ik), this.limits.confirmMs)
    if (ik && this.lost.has(ik) && this.isVoiceDevice(s)) this.clearLost(ik)
    const m = this.mine
    if (!m || m.timer === null || !ik || !this.deps.member(m.room, ik)) return
    void (async () => {
      if (!(await this.deps.allowed(m.room, m.ch, ik)) || this.mine !== m) return
      if (s.state !== 'ready' || !this.deps.member(m.room, ik)) return
      this.sendTo(s, this.own(m))
      this.tell(s, m.room, m.ch, ik)
      this.refuseOn(s, m, ik)
      this.resync()
    })().catch(() => {})
  }

  private confirm(s: Session, ik: string) {
    if (s.state !== 'ready') return
    const now = this.deps.clock.now()
    for (const room of this.roster.roomsOf(ik)) {
      const st = this.roster.state(room, ik, now)
      if (!st || st.direct || st.dk !== s.remote?.dk) continue
      this.roster.forget(room, ik)
      this.refuted.set(ik, now + this.limits.ttlMs)
      this.deps.onChange(room)
      if (this.mine?.room === room) this.resync()
    }
  }

  // Passed-on frames about `ik` signed on its device `dk` don't count: we have a session with
  // that device (it speaks for itself), or they didn't confirm one lately.
  private ownWordOnly(ik: string, dk: string, now: number) {
    const until = this.refuted.get(ik)
    if (until !== undefined && until <= now) this.refuted.delete(ik)
    if (until !== undefined && until > now) return true
    return this.deps
      .sessionsOf(ik)
      .some(s => s.remote?.dk === dk && s.openedAt > 0 && now - s.openedAt >= this.limits.confirmMs)
  }

  // The session with the device a participant is in voice on: the one that signed its state.
  private voiceSession(room: string, ik: string): Session | null {
    const st = this.roster.state(room, ik, this.deps.clock.now())
    if (!st) return null
    return this.deps.sessionsOf(ik).find(s => s.remote?.dk === st.dk) ?? null
  }

  private isVoiceDevice(s: Session) {
    const r = s.remote
    if (!r) return false
    const now = this.deps.clock.now()
    return this.roster.roomsOf(r.ik).some(room => this.roster.state(room, r.ik, now)?.dk === r.dk)
  }

  // Whom we hear in a channel, to `s` (about anyone but `ik`), at most listMax of them.
  private tell(s: Session, room: string, ch: string, ik: string) {
    const now = this.deps.clock.now()
    const me = this.deps.me()
    for (const p of this.roster.in(room, ch, now).slice(0, this.limits.listMax)) {
      const st = this.roster.state(room, p, now)
      if (p === ik || p === me || !st || !this.deps.member(room, p)) continue
      this.sendTo(s, this.frameOf(room, p, st))
    }
  }

  // The session with a participant's voice device closed: unless it comes back or the
  // participant is heard of again (through others too), it is gone after lostMs.
  private closed(s: Session) {
    const r = s.remote
    if (!r || this.lost.has(r.ik)) return
    const { ik, dk } = r
    if (this.deps.sessionsOf(ik).some(x => x !== s && x.remote?.dk === dk)) return
    const now = this.deps.clock.now()
    const heard: { room: string; n: number }[] = []
    for (const room of this.roster.roomsOf(ik)) {
      const st = this.roster.state(room, ik, now)
      if (st?.dk === dk) heard.push({ room, n: st.n })
    }
    if (!heard.length) return
    this.lost.set(
      ik,
      this.deps.clock.set(() => {
        this.lost.delete(ik)
        for (const { room, n } of heard) {
          if (this.voiceSession(room, ik)) continue
          if (this.roster.state(room, ik, this.deps.clock.now())?.n !== n) continue
          this.roster.forget(room, ik)
          this.deps.onChange(room)
          if (this.mine?.room === room) this.resync()
        }
      }, this.limits.lostMs)
    )
    if (this.keeps(ik, dk)) this.deps.wake?.()
  }

  private clearLost(ik: string) {
    const t = this.lost.get(ik)
    if (t !== undefined) this.deps.clock.clear(t)
    this.lost.delete(ik)
  }

  private sendTo(
    s: Session,
    f: VoiceFrame | VoiceRtcFrame | VoiceRefuse | GuestFrame | VoiceKey | null
  ) {
    if (f && s.state === 'ready') void s.send(f as unknown as Message).catch(() => {})
  }

  // Frames a session sends us, within its bucket; the rest is dropped.
  private allow(s: Session) {
    const now = this.deps.clock.now()
    const { inPerSec, inBurst } = this.limits
    const b = this.rate.get(s) ?? { tokens: inBurst, at: now }
    b.tokens = Math.min(inBurst, b.tokens + ((now - b.at) * inPerSec) / 1000)
    b.at = now
    this.rate.set(s, b)
    if (b.tokens < 1) return false
    b.tokens -= 1
    return true
  }

  // Frames we pass on over a link, within its budget a second.
  private allowOut(s: Session) {
    const sec = Math.floor(this.deps.clock.now() / 1000)
    let o = this.out.get(s)
    if (!o || o.sec !== sec) {
      o = { sec, n: 0 }
      this.out.set(s, o)
    }
    if (o.n >= this.limits.linkPerSec) return false
    o.n += 1
    return true
  }

  // ----- Actions -----

  private next() {
    this.n = Math.max(this.n + 1, this.deps.clock.now())
    return this.n
  }

  private own(m: Mine, on = true): VoiceFrame | null {
    const key = this.deps.signer()
    if (!key || (on && this.away)) return null
    const me = this.deps.me()
    const f = {
      room: m.room,
      ch: m.ch,
      on,
      n: this.next(),
      ...(on && m.video ? { video: true } : {}),
      ...(on && m.plan.declared.length ? { relays: m.plan.declared } : {}),
    }
    const sig = signTagged(key.sk, VOICE_TAG, voiceBody(f, me))
    const frame: VoiceFrame = { t: 'gvoice', ...f, dk: key.dk, sig }
    const sfu = on ? this.advert(m, f, key.sk) : null
    if (sfu) frame.sfu = sfu
    if (on && m.limit > 0) {
      const sig = signTagged(key.sk, SEAT_TAG, seatBody(f, me, m.joined))
      frame.seat = { joined: m.joined, sig }
    }
    if (on && (m.camera || m.screen)) {
      const shown = {
        ...(m.camera ? { c: true as const } : {}),
        ...(m.screen ? { s: true as const } : {}),
      }
      const sig = signTagged(key.sk, VIDEO_TAG, videoBody({ ...f, vid: shown }, me))
      frame.vid = { ...shown, sig }
    }
    const { muted, deafened } = on ? this.deps.audio() : NO_AUDIO
    if (!muted && !deafened) return frame
    const flags = {
      ...(muted ? { m: true as const } : {}),
      ...(deafened ? { d: true as const } : {}),
    }
    const audSig = signTagged(key.sk, AUDIO_TAG, audioBody({ ...f, aud: flags }, me))
    return { ...frame, aud: { ...flags, sig: audSig } }
  }

  // What we say about the media server we can use, signed for the frame `f`.
  private advert(m: Mine, f: { room: string; ch: string; n: number }, sk: Uint8Array) {
    const s = m.sfu
    if (!s) return null
    const a = {
      host: s.host,
      ...(s.rid !== null ? { rid: s.rid } : {}),
      ...(s.sid !== null ? { sid: s.sid } : {}),
    }
    return { ...a, sig: signTagged(sk, SFU_TAG, sfuBody(f, this.deps.me(), a)) }
  }

  // Our frame to everyone who may hear it, with what it says about our audio noted.
  private tellAll(m: Mine) {
    const { muted, deafened } = this.deps.audio()
    const f = this.own(m)
    if (!f) return
    m.said = { muted, deafened }
    this.broadcast(f)
  }

  private frameOf(room: string, ik: string, st: VoiceState): VoiceFrame {
    return {
      t: 'gvoice',
      room,
      ch: st.ch,
      on: st.on,
      n: st.n,
      ...(st.video ? { video: true } : {}),
      ...(st.relays.length ? { relays: st.relays } : {}),
      ik,
      dk: st.dk,
      sig: st.sig,
      ...(st.aud ? { aud: st.aud } : {}),
      ...(st.vid ? { vid: st.vid } : {}),
      ...(st.seat ? { seat: st.seat } : {}),
      ...(st.sfu ? { sfu: st.sfu } : {}),
    }
  }

  // Our frame to every member of the room who may view the channel.
  // Sent at once where the answer is known (a page closing has no time to wait).
  private broadcast(f: VoiceFrame | null) {
    if (!f) return
    for (const s of this.deps.sessions(f.room)) {
      const ik = s.remote?.ik
      if (!ik) continue
      const ok = this.deps.allowed(f.room, f.ch, ik)
      if (ok === true) this.sendTo(s, f)
      else if (ok !== false) void ok.then(yes => yes && this.sendTo(s, f)).catch(() => {})
    }
  }

  private userLimit(room: string, ch: string) {
    return this.deps.userLimit?.(room, ch) ?? 0
  }

  private present(room: string, ch: string) {
    const now = this.deps.clock.now()
    const found = new Map<string, number>()
    for (const [ik, state] of this.roster.inChannel(room, ch, now)) {
      if (ik !== this.deps.me() && this.deps.member(room, ik)) found.set(ik, state.joined)
    }
    return found
  }

  private full(room: string, ch: string) {
    const limit = this.userLimit(room, ch)
    return (
      limit > 0 &&
      !this.deps.bypassLimit?.(room, ch, this.deps.me()) &&
      voiceLimitReached(this.present(room, ch).size, limit)
    )
  }

  // Everyone saw their incumbents before they joined. Unseen contenders for the last seats
  // are ordered by their signed start and identity once their fresh announcements arrive.
  private seats(m: Mine) {
    const limit = this.userLimit(m.room, m.ch)
    if (limit && (!m.limit || limit < m.limit)) m.incumbents = m.seated
    m.limit = limit
    const me = this.deps.me()
    const all = this.present(m.room, m.ch)
    all.set(me, m.joined)
    if (!limit) return all
    const known = new Map<string, number>()
    const contenders: [string, number][] = []
    for (const [ik, joined] of all) {
      if (m.incumbents.get(ik) === joined) known.set(ik, joined)
      else contenders.push([ik, joined])
    }
    for (const [ik, joined] of contenders.sort(([a, x], [b, y]) => x - y || (a < b ? -1 : 1)))
      if (!voiceLimitReached(known.size, limit) || this.deps.bypassLimit?.(m.room, m.ch, ik))
        known.set(ik, joined)
    return known
  }

  // Whether we may join: checked before anything else ends (`leaveOthers`, our other call or
  // voice channel) or the plan is made.
  async join(
    room: string,
    ch: string,
    o: {
      plan: VoicePlan | (() => Promise<VoicePlan>)
      muted: boolean | (() => boolean)
      leaveOthers?: () => void
    }
  ) {
    const media = this.media
    const acquire = this.claim
    const me = this.deps.me()
    const attempt = ++this.joining
    const current = () =>
      attempt === this.joining &&
      this.media === media &&
      this.claim === acquire &&
      this.deps.me() === me
    if (!media || !this.deps.isVoice(room, ch)) throw new Error(NO_VOICE)
    const admission = async () => {
      const allowed = await this.deps.allowed(room, ch, me)
      if (!current()) return false
      if (!allowed || !this.deps.isVoice(room, ch)) throw new Error(NO_VOICE)
      if (this.mine?.room === room && this.mine.ch === ch) return false
      if (this.full(room, ch)) throw voiceChannelFull()
      return true
    }
    if (!(await admission())) return
    const plan = typeof o.plan === 'function' ? await o.plan() : o.plan
    if (!current()) return
    if (typeof o.plan === 'function' && !(await admission())) return
    // A confirmed switch can release our own previous seat while this request is
    // waiting. Its leave callback only owns that seat, never the replacement.
    let owned: Mine | null = null
    const claim = acquire
      ? await acquire(
          room,
          () => {
            if (owned && this.mine === owned) this.endCurrent()
          },
          () => current() && this.deps.isVoice(room, ch) && !this.full(room, ch)
        )
      : null
    const valid = () => current() && (!acquire || claim?.current() === true)
    if (!valid()) {
      claim?.release()
      if (current() && this.full(room, ch)) throw voiceChannelFull()
      return
    }
    let muted: boolean
    try {
      if (!(await admission()) || !valid()) {
        claim?.release()
        return
      }
      o.leaveOthers?.()
      muted = typeof o.muted === 'function' ? o.muted() : o.muted
    } catch (e) {
      claim?.release()
      throw e
    }
    this.endCurrent()
    this.away = false
    const incumbents = this.present(room, ch)
    // A later join sorts after every occupant it already saw, also across clock skew.
    for (const stamp of incumbents.values()) this.n = Math.max(this.n, stamp)
    const joined = this.next()
    const host = this.deps.sfu?.() ?? null
    const m: Mine = {
      claim,
      room,
      ch,
      video: false,
      camera: false,
      screen: false,
      plan,
      since: this.deps.clock.now(),
      joined,
      limit: this.userLimit(room, ch),
      incumbents,
      seated: new Map(incumbents).set(this.deps.me(), joined),
      crowded: false,
      timer: null,
      said: this.deps.audio(),
      audioAt: -Infinity,
      audioTimer: null,
      sfu: host
        ? {
            host,
            keys: new P2pFrameKeys(this.deps.clock),
            rid: null,
            sid: null,
            peers: new Map(),
            publishers: new Map(),
            sent: new Map(),
            rotating: false,
            again: false,
            early: new Map(),
          }
        : null,
    }
    owned = m
    this.mine = m
    this.refreshMedia(room)
    this.changed()
    try {
      await media.join(me, { p2pRoom: room, ch }, muted)
      if (this.mine !== m) return
      // Microphone permission can stay pending through an access change.
      const allowed = await this.deps.allowed(room, ch, me)
      if (this.mine !== m) return
      if (claim && !claim.current()) return this.endCurrent()
      if (!allowed || !this.deps.isVoice(room, ch)) throw new Error(NO_VOICE)
    } catch (e) {
      if (this.mine === m) this.endCurrent()
      throw e
    }
    this.resync(m)
    if (m.crowded) throw voiceChannelFull()
    if (this.mine !== m) return
    this.tellAll(m)
    this.arm(m)
    this.deps.onChange(room)
    this.deps.wake?.()
  }

  private arm(m: Mine) {
    m.timer = this.deps.clock.set(() => {
      if (this.mine !== m) return
      this.tellAll(m)
      this.arm(m)
    }, this.limits.refreshMs)
  }

  leave() {
    this.joining += 1
    this.endCurrent()
  }

  private endCurrent() {
    const m = this.mine
    if (!m) return
    this.mine = null
    m.claim?.release()
    if (m.timer !== null) {
      this.deps.clock.clear(m.timer)
      this.broadcast(this.own(m, false))
    }
    if (m.audioTimer !== null) this.deps.clock.clear(m.audioTimer)
    m.sfu?.keys.dispose()
    this.ok.clear()
    this.no.clear()
    this.refusedBy.clear()
    this.asking.clear()
    this.synced.clear()
    this.media?.leave()
    this.deps.onChange(m.room)
    this.changed()
  }

  // The page may be going away (beforeunload): the others hear we left while there is still time
  // to seal and send it. Until `back()` (the page stayed: it is used again), nothing says we are
  // in, refreshes included, so a slow navigation or reload never brings us back as a ghost.
  goodbye() {
    const m = this.mine
    if (!m || m.timer === null || this.away) return
    this.broadcast(this.own(m, false))
    this.away = true
  }

  back() {
    const m = this.mine
    if (!this.away) return
    this.away = false
    if (m) this.tellAll(m)
  }

  // Our camera or our screen share went on or off.
  setVideo(camera: boolean, screen = false) {
    const m = this.mine
    if (!m || (m.camera === camera && m.screen === screen)) return
    m.video = camera || screen
    m.camera = camera
    m.screen = screen
    if (m.timer === null) return
    this.tellAll(m)
    this.deps.onChange(m.room)
  }

  // Our mic or sound went on or off: a new frame says so, one every gapMs at most (the latest
  // goes when the gap is over).
  setAudio() {
    const m = this.mine
    if (!m || m.audioTimer !== null) return
    const go = () => {
      m.audioTimer = null
      const { muted, deafened } = this.deps.audio()
      // Until the join is out, its own frame says it.
      if (this.mine !== m || m.timer === null) return
      if (m.said.muted === muted && m.said.deafened === deafened) return
      m.audioAt = this.deps.clock.now()
      this.tellAll(m)
      this.deps.onChange(m.room)
    }
    const wait = m.audioAt + this.limits.gapMs - this.deps.clock.now()
    if (wait <= 0) go()
    else m.audioTimer = this.deps.clock.set(go, wait)
  }

  // We left the room or were removed: out of its voice too.
  forget(room: string) {
    if (this.mine?.room === room) this.leave()
    this.roster.forget(room)
    this.guests.forget(room)
  }

  // ----- Views -----

  // Whether a participant of our channel said its mic is off.
  heardMuted(ik: string): boolean {
    const m = this.mine
    if (!m) return false
    const st = this.roster.state(m.room, ik, this.deps.clock.now())
    return st?.ch === m.ch && st.aud?.m === true
  }

  // Who is in each voice channel of the room: us while we are in one, and whom we heard of.
  channels(room: string): Record<string, VoiceUser[]> {
    const now = this.deps.clock.now()
    const out: Record<string, VoiceUser[]> = {}
    const m = this.mine
    const all: (VoiceUser & { ch: string; since: number; guest?: VoiceRights })[] = []
    for (const [g, st] of this.guests.all(room, now)) {
      const rule = this.guestRule(room, st.ch, st.via, g)
      if (rule)
        all.push({
          ik: guestVoiceName(g),
          ch: st.ch,
          video: false,
          muted: false,
          deafened: false,
          since: st.since,
          guest: { speak: rule.speak && !st.hushed, video: false },
          ...(rule.muted || st.hushed ? { hushed: true as const } : {}),
        })
    }
    for (const [ch, iks] of this.roster.channels(room, now))
      for (const ik of iks) {
        const st = this.roster.state(room, ik, now)
        if (st && this.deps.member(room, ik) && this.deps.isVoice(room, ch))
          all.push({
            ik,
            ch,
            video: st.video,
            ...(st.vid?.c ? { camera: true as const } : {}),
            ...(st.vid?.s ? { screen: true as const } : {}),
            muted: st.aud?.m === true,
            deafened: st.aud?.d === true,
            since: st.since,
          })
      }
    if (m && m.room === room) {
      const { muted, deafened } = this.deps.audio()
      all.push({
        ik: this.deps.me(),
        ch: m.ch,
        video: m.video,
        ...(m.camera ? { camera: true as const } : {}),
        ...(m.screen ? { screen: true as const } : {}),
        muted,
        deafened,
        since: m.since,
      })
    }
    all.sort((a, b) => a.since - b.since || (a.ik < b.ik ? -1 : 1))
    const channelMedia = new Map<string, MediaSelection>()
    for (const { ik, ch, video, camera, screen, muted, deafened, guest, hushed } of all) {
      const may = guest ?? this.rights(room, ch, ik)
      let choices = channelMedia.get(ch)
      if (choices === undefined) {
        choices = this.mediaChoices(room, ch)
        channelMedia.set(ch, choices)
      }
      const visible = may.video && (choices.cameraAllowed || choices.screenAllowed)
      const user: VoiceUser = {
        ik,
        video: video && visible,
        ...(camera && may.video && choices.cameraAllowed ? { camera: true as const } : {}),
        ...(screen && may.video && choices.screenAllowed ? { screen: true as const } : {}),
        muted,
        deafened,
        ...(hushed ? { hushed } : {}),
      }
      if (!may.speak) user.silenced = true
      if (!visible) user.unseen = true
      ;(out[ch] ??= []).push(user)
    }
    return out
  }

  // Participants of our channel to keep sessions with (outside the link budget, at most
  // keepMax, longest there first), and to dial.
  private kept(): string[] {
    const m = this.mine
    if (!m) return []
    const me = this.deps.me()
    return this.roster
      .in(m.room, m.ch, this.deps.clock.now())
      .filter(ik => ik !== me && m.seated.has(ik) && !this.no.has(ik) && !this.refusedBy.has(ik))
      .slice(0, this.limits.keepMax)
  }

  // The bridges of the guests in our channel, and on a bridge the participants of the channels
  // it seats guests in, with the device to reach (any of a bridge's).
  private guestPeers(): Map<string, string | undefined> {
    const now = this.deps.clock.now()
    const out = new Map<string, string | undefined>()
    const m = this.mine
    if (m) for (const via of this.guests.vias(m.room, m.ch, now)) out.set(via, undefined)
    for (const { room, ch } of this.hosting())
      for (const ik of this.roster.in(room, ch, now).slice(0, this.limits.keepMax))
        if (this.deps.member(room, ik)) out.set(ik, this.roster.state(room, ik, now)?.dk)
    out.delete(this.deps.me())
    return out
  }

  // `dk`: only the session with the device they are in voice on.
  keeps(ik: string | undefined, dk?: string) {
    const peer = ik === undefined ? undefined : this.guestPeers()
    if (ik && peer?.has(ik)) {
      const want = peer.get(ik)
      return dk === undefined || want === undefined || want === dk
    }
    const m = this.mine
    if (!m || !ik || !this.kept().includes(ik)) return false
    return dk === undefined || this.roster.state(m.room, ik, this.deps.clock.now())?.dk === dk
  }

  // Participants without a session with their voice device: that device to dial.
  targets(): { ik: string; certs: Cert[] }[] {
    const out: { ik: string; certs: Cert[] }[] = []
    for (const [ik, dk] of this.guestPeers()) {
      if (this.deps.sessionsOf(ik).some(s => dk === undefined || s.remote?.dk === dk)) continue
      const certs = (this.deps.certs(ik)?.certs ?? []).filter(c => dk === undefined || c.dk === dk)
      if (certs.length) out.push({ ik, certs })
    }
    const m = this.mine
    if (!m) return out
    const now = this.deps.clock.now()
    for (const ik of this.kept()) {
      const st = this.roster.state(m.room, ik, now)
      if (!st || this.voiceSession(m.room, ik)) continue
      const certs = (this.deps.certs(ik)?.certs ?? []).filter(c => c.dk === st.dk)
      if (certs.length) out.push({ ik, certs })
    }
    return out
  }

  // ----- Media -----

  // Media with every participant we have a session with (or had media with), once their relays
  // are allowed.
  private resync(initial?: Mine) {
    const m = this.mine
    const media = this.media
    if (!m || !media || (m.timer === null && m !== initial)) return
    const me = this.deps.me()
    const now = this.deps.clock.now()
    m.seated = this.seats(m)
    if (!m.seated.has(me)) {
      m.crowded = true
      const announced = m.timer !== null
      this.leave()
      if (announced) this.deps.onFull?.()
      return
    }
    const participants = new Map<string, string>()
    const replaced = new Set<string>()
    for (const ik of this.roster.in(m.room, m.ch, now)) {
      const st = this.roster.state(m.room, ik, now)
      if (ik === me || !st || !m.seated.has(ik)) continue
      const key = st.relays.join(',')
      if (this.no.get(ik) === key || this.refusedBy.has(ik)) continue
      if (!m.plan.hidesIp && st.relays.length && this.ok.get(ik) !== key) {
        this.ask(m, ik, key, st.relays)
        continue
      }
      const previous = this.synced.get(ik)
      if (previous !== undefined && previous !== st.dk) replaced.add(ik)
      if (previous === st.dk || this.voiceSession(m.room, ik)) participants.set(ik, st.dk)
    }
    for (const g of this.guests.in(m.room, m.ch, now)) {
      const st = this.guests.state(m.room, g, now)
      if (st && this.guestRule(m.room, m.ch, st.via, g)) {
        const name = guestVoiceName(g)
        if (this.synced.has(name) && this.synced.get(name) !== st.via) replaced.add(name)
        participants.set(name, st.via)
      }
    }
    this.synced = participants
    const users = [...participants.keys()]
    const moved = m.sfu ? this.sfuSync(m, m.sfu, users) : false
    media.sync([me, ...users], replaced)
    if (moved && m.timer !== null && this.mine === m) this.tellAll(m)
    this.changed()
  }

  // ----- The media server -----

  // Participants of our channel on our instance, the call there, and who holds our secret: a
  // newcomer or a leaver among them draws a new one. True when the call there changed.
  private sfuSync(m: Mine, s: SfuCall, users: string[]) {
    const now = this.deps.clock.now()
    const peers = new Map<string, string>()
    for (const ik of users) {
      const state = this.roster.state(m.room, ik, now)
      if (
        state?.ch === m.ch &&
        state.sfu?.host === s.host &&
        this.deps.device(m.room, ik, state.dk)
      )
        peers.set(ik, state.dk)
    }
    const rid = this.pickRid(m, s, now)
    const moved = rid !== s.rid
    if (moved) {
      s.rid = rid
      s.sid = null
    }
    let changed = peers.size !== s.peers.size
    for (const [ik, dk] of s.peers) {
      if (peers.get(ik) === dk) continue
      changed = true
      s.keys.drop(ik)
      s.sent.delete(ik)
    }
    const publishers = new Map<string, string | null>()
    for (const [ik, dk] of peers) {
      const early = s.early.get(ik)
      s.early.delete(ik)
      if (early?.dk === dk) s.keys.add(ik, early.id, early.k)
      const advert = this.roster.state(m.room, ik, now)?.sfu
      if (advert?.rid !== rid || advert.sid === undefined) continue
      const sid = String(advert.sid)
      // Conflicting signed claims are ambiguous, even if one came first.
      publishers.set(sid, publishers.has(sid) ? null : ik)
    }
    const renamed =
      publishers.size !== s.publishers.size ||
      [...publishers].some(([sid, ik]) => s.publishers.get(sid) !== ik)
    s.peers = peers
    s.publishers = publishers
    if (renamed || changed) s.keys.changed()
    if (changed) this.rotateKeys(m, s)
    else this.sendKeys(m, s)
    return moved
  }

  // The call on our instance's server: the one most participants there are in (the smaller id
  // on a tie), else a new one. Joining with none, we take theirs instead of voting for our own.
  private pickRid(m: Mine, s: SfuCall, now: number): string {
    const votes = new Map<string, number>()
    if (s.rid !== null) votes.set(s.rid, 1)
    for (const [ik, state] of this.roster.inChannel(m.room, m.ch, now)) {
      const a = state.sfu
      if (ik !== this.deps.me() && m.seated.has(ik) && a?.host === s.host && a.rid !== undefined)
        votes.set(a.rid, (votes.get(a.rid) ?? 0) + 1)
    }
    let best: [string, number] | null = null
    for (const v of votes)
      if (!best || v[1] > best[1] || (v[1] === best[1] && v[0] < best[0])) best = v
    return best?.[0] ?? b64u(randomBytes(32))
  }

  private withdraw(m: Mine, s: SfuCall) {
    if (this.mine !== m || m.sfu !== s) return
    m.sfu = null
    s.keys.dispose()
    this.resync()
    if (m.timer !== null && this.mine === m) this.tellAll(m)
  }

  private rotateKeys(m: Mine, s: SfuCall) {
    if (s.rotating) {
      s.again = true
      return
    }
    s.rotating = true
    s.keys.rotate().then(
      () => {
        s.rotating = false
        if (this.mine !== m || m.sfu !== s) return
        if (!s.again) return this.sendKeys(m, s)
        s.again = false
        this.rotateKeys(m, s)
      },
      () => {
        // Never give a newcomer the secret that a former device still holds.
        this.withdraw(m, s)
      }
    )
  }

  // Our current secret to each participant on our instance that doesn't hold it yet, over the
  // session with the device it is in voice on.
  private sendKeys(m: Mine, s: SfuCall) {
    if (s.rotating) return
    const { id, k } = s.keys.own()
    let frame: VoiceKey | null = null
    for (const [ik, dk] of s.peers) {
      const last = s.sent.get(ik)
      if (last?.id === id && last.session.state === 'ready') continue
      const session = this.voiceSession(m.room, ik)
      if (session?.state !== 'ready' || session.remote?.dk !== dk || !this.sfuPeer(ik)) continue
      frame ??= { t: 'gvkey', room: m.room, ch: m.ch, id, k: b64u(k) }
      const delivery = { id, session }
      s.sent.set(ik, delivery)
      void session.send(frame as unknown as Message).catch(() => {
        if (s.sent.get(ik) === delivery) s.sent.delete(ik)
      })
    }
  }

  // The frame keys while this device can take the call through its instance's media server.
  sfuKeys(): P2pFrameKeys | null {
    return this.mine?.sfu?.keys ?? null
  }

  // The call on the media server to join.
  sfuRid(): string | null {
    return this.mine?.sfu?.rid ?? null
  }

  // Whether participant `ik` takes the call through the same media server.
  sfuPeer(ik: string): boolean {
    const m = this.mine
    const s = m?.sfu
    if (!m || !s) return false
    const st = this.roster.state(m.room, ik, this.deps.clock.now())
    return (
      st?.ch === m.ch &&
      st.sfu?.host === s.host &&
      s.peers.get(ik) === st.dk &&
      this.deps.member(m.room, ik) &&
      this.deps.device(m.room, ik, st.dk)
    )
  }

  // The participant behind a server id in our call there.
  sfuUser(sid: string): string | null {
    const m = this.mine
    const s = m?.sfu
    if (!m || !s || s.rid === null) return null
    const ik = s.publishers.get(sid)
    if (!ik || !this.sfuPeer(ik)) return null
    const a = this.roster.state(m.room, ik, this.deps.clock.now())?.sfu
    return a?.rid === s.rid && String(a.sid) === sid ? ik : null
  }

  // We joined the call `rid` on the server as `sid`, or left it (null): the others hear it.
  sfuJoined(rid: string, sid: number | null) {
    const m = this.mine
    const s = m?.sfu
    if (!m || !s || s.rid !== rid || s.sid === sid) return
    s.sid = sid
    if (m.timer !== null) this.tellAll(m)
  }

  // A participant whose relays we refused hears it on its voice session, also one that comes up
  // after the answer.
  private refuseOn(s: Session, m: Mine, ik: string) {
    const st = this.roster.state(m.room, ik, this.deps.clock.now())
    if (!st?.relays.length || this.no.get(ik) !== st.relays.join(',')) return
    if (this.voiceSession(m.room, ik) === s)
      this.sendTo(s, { t: 'gvrefuse', room: m.room, ch: m.ch, relays: st.relays })
  }

  private ask(m: Mine, ik: string, key: string, hosts: string[]) {
    if (this.asking.has(ik)) return
    this.asking.add(ik)
    void this.consent(hosts, ik).then(
      denied => {
        if (this.mine !== m) return
        this.asking.delete(ik)
        if (denied === null) this.ok.set(ik, key)
        else {
          this.no.set(ik, key)
          this.denied(ik)
          const s = this.voiceSession(m.room, ik)
          if (s) this.refuseOn(s, m, ik)
        }
        this.resync()
      },
      () => {
        if (this.mine === m) this.asking.delete(ik)
      }
    )
  }

  // rtc.ts Signaler: one negotiation step to a participant, over our session with the device
  // it is in voice on.
  send(to: string, target: RtcTarget, payload: RtcPayload) {
    const m = this.mine
    if (!m || target.p2pRoom !== m.room || target.ch !== m.ch) return
    const g = guestIdOf(to)
    if (g !== null) {
      const st = this.guests.state(m.room, g, this.deps.clock.now())
      const s = st?.ch === m.ch ? this.deps.sessionsOf(st.via)[0] : undefined
      if (st && s)
        this.sendTo(s, {
          t: 'gvrtc',
          to: st.via,
          target: { p2pRoom: m.room, ch: m.ch },
          payload,
          g,
        })
      return
    }
    const s = this.voiceSession(m.room, to)
    if (s) this.sendTo(s, { t: 'gvrtc', to, target: { p2pRoom: m.room, ch: m.ch }, payload })
  }

  // ----- Incoming -----

  private async onFrame(raw: Message, s: Session) {
    const read = readVoiceFrame(raw)
    const from = s.remote?.ik
    if ('strike' in read) return s.strike(read.strike)
    if ('unknown' in read) return
    if (!from) return s.strike(unentitled('voice'))
    const f = read.v
    if (!this.allow(s)) return
    const { room, ch } = f
    const ik = f.ik ?? from
    if (ik === this.deps.me()) return
    if (!this.deps.member(room, from) || !this.deps.member(room, ik)) return
    if (!this.deps.isVoice(room, ch)) return
    const now = this.deps.clock.now()
    const direct = f.ik === undefined
    // Our own frames are signed by the device we send them from.
    if (direct && f.dk !== s.remote?.dk) return
    if (!direct && this.ownWordOnly(ik, f.dk, now)) return
    if (!direct && f.n < now - this.limits.ttlMs - this.limits.skewMs) return
    // A device the room doesn't list (yet) for them: dropped. A bad signature strikes, also one
    // over what they say about their audio, which then goes alone.
    if (!this.deps.device(room, ik, f.dk)) return
    if (!verifyTagged(f.dk, VOICE_TAG, voiceBody(f, ik), f.sig))
      return s.strike(badSignature('voice'))
    if (f.aud && !verifyTagged(f.dk, AUDIO_TAG, audioBody(f, ik), f.aud.sig)) {
      s.strike(badSignature('audio'))
      delete f.aud
    }
    if (f.vid && !verifyTagged(f.dk, VIDEO_TAG, videoBody(f, ik), f.vid.sig)) {
      s.strike(badSignature('video'))
      delete f.vid
    }
    if (f.sfu && !verifyTagged(f.dk, SFU_TAG, sfuBody(f, ik, f.sfu), f.sfu.sig)) {
      s.strike(badSignature('sfu'))
      delete f.sfu
    }
    if (f.seat && !verifyTagged(f.dk, SEAT_TAG, seatBody(f, ik, f.seat.joined), f.seat.sig)) {
      s.strike(badSignature('seat'))
      delete f.seat
    }
    if (!(await this.deps.allowed(room, ch, from))) return
    if (ik !== from && !(await this.deps.allowed(room, ch, ik))) return
    const was = this.roster.state(room, ik, now)
    // Their own word counts while we still hear them on their voice device's session.
    if (!direct && was?.direct && !this.voiceSession(room, ik)) this.roster.demote(room, ik)
    const known = was?.ch === ch
    const limit = this.userLimit(room, ch)
    const rosterMax = limit ? limit + this.limits.listMax : this.limits.listMax
    if (f.on && !known && this.roster.count(room, ch, now) >= rosterMax) return
    const ours = this.mine
    const observedStart =
      ours?.room === room && ours.ch === ch ? Math.max(now, ours.joined + 1) : now
    if (!this.roster.apply(room, ik, f, now, direct, this.limits.skewMs, observedStart)) return
    this.forward(f, ik, s)
    const mine = this.mine
    if (mine?.room === room && mine.ch === ch) this.media?.noteMuted?.(ik, f.aud?.m === true)
    // A newcomer to the channel hears whom we know in it, at most once per refresh.
    const tk = `${room}\n${ch}\n${ik}`
    if (
      direct &&
      f.on &&
      !known &&
      now - (this.told.get(tk) ?? -Infinity) >= this.limits.refreshMs
    ) {
      this.told.set(tk, now)
      const m = this.mine
      if (m && m.timer !== null && m.room === room && m.ch === ch) this.sendTo(s, this.own(m))
      this.tell(s, room, ch, ik)
    }
    this.deps.onChange(room)
    const m = this.mine
    if (!m || m.room !== room) return
    this.resync()
    if (f.on && ch === m.ch && !this.voiceSession(room, ik)) this.deps.wake?.()
  }

  // On to the room's other links who may view the channel (see the top): each state of a member
  // once, one every gapMs (the latest waits for the gap), an unchanged one every relayMs.
  private forward(f: VoiceFrame, ik: string, from: Session) {
    const k = `${f.room}\n${ik}`
    const now = this.deps.clock.now()
    let r = this.relayed.get(k)
    if (!r) {
      r = { at: -Infinity, n: -1, key: '', due: null, timer: null }
      this.relayed.set(k, r)
    }
    if (f.n <= r.n) return
    // During a gap the newest always waits (an older one is never passed on last); whether it
    // still says something new is decided when it goes.
    if (r.timer !== null || now - r.at < this.limits.gapMs) {
      if (!r.due || f.n > r.due.f.n) r.due = { f, from }
      const rr = r
      rr.timer ??= this.deps.clock.set(
        () => {
          rr.timer = null
          const d = rr.due
          rr.due = null
          if (d && d.f.n > rr.n) this.maybePass(rr, d.f, ik, d.from)
        },
        Math.max(0, this.limits.gapMs - (now - r.at))
      )
      return
    }
    this.maybePass(r, f, ik, from)
  }

  // An unchanged state goes on at most every relayMs.
  private maybePass(r: Relayed, f: VoiceFrame, ik: string, from: Session) {
    if (r.key === stateKey(f) && this.deps.clock.now() - r.at < this.limits.relayMs) return
    this.pass(r, f, ik, from)
  }

  private pass(r: Relayed, f: VoiceFrame, ik: string, from: Session) {
    r.at = this.deps.clock.now()
    r.n = f.n
    r.key = stateKey(f)
    const out: VoiceFrame = { ...f, ik }
    for (const s of this.deps.links(f.room)) {
      const to = s.remote?.ik
      if (s === from || !to || to === ik) continue
      const ok = this.deps.allowed(f.room, f.ch, to)
      const go = () => this.allowOut(s) && this.sendTo(s, out)
      if (ok === true) go()
      else if (ok !== false) void ok.then(yes => yes && go()).catch(() => {})
    }
  }

  // A participant's frame secret, from the device it is in voice on. One that comes before its
  // state waits for it.
  private onKey(raw: Message, s: Session) {
    const read = readVoiceKey(raw)
    const from = s.remote?.ik
    if ('strike' in read) return s.strike(read.strike)
    if ('unknown' in read) return
    if (!from) return s.strike(unentitled('key'))
    const f = read.v
    if (!this.allow(s)) return
    const m = this.mine
    const sfu = m?.sfu
    if (!m || !sfu || f.room !== m.room || f.ch !== m.ch || !this.deps.member(m.room, from)) return
    const k = bytesOf(f.k, P2P_SECRET_BYTES)
    if (!k) return
    const st = this.roster.state(m.room, from, this.deps.clock.now())
    if (st?.ch === m.ch && st.dk === s.remote?.dk && this.sfuPeer(from))
      return void sfu.keys.add(from, f.id, k)
    if (sfu.early.has(from) || sfu.early.size < this.limits.listMax)
      sfu.early.set(from, { id: f.id, k, dk: s.remote?.dk ?? '' })
  }

  private onRtc(raw: Message, s: Session) {
    const read = readVoiceRtc(raw)
    const from = s.remote?.ik
    if ('strike' in read) return s.strike(read.strike)
    if ('unknown' in read) return
    if (!from) return s.strike(unentitled('rtc'))
    const f = read.v
    if (f.to !== this.deps.me()) return s.strike(unentitled('rtc'))
    const g = rtcGuest(raw)
    if (g === null) return s.strike(struck('g').strike)
    if (g !== undefined) return this.onGuestRtc(f, g, from)
    const m = this.mine
    // Late frames of a channel we left, anyone we don't connect media with, and their other
    // devices are dropped.
    if (!m || f.target.p2pRoom !== m.room || f.target.ch !== m.ch || !this.synced.has(from)) return
    if (this.voiceSession(m.room, from) !== s) return
    void this.media?.onSignal(from, f.payload, f.target).catch(() => {})
  }

  // A negotiation step about guest `g`: on a bridge from a participant of a channel it seats the
  // guest in, for the guest; on a participant from the bridge that seats the guest in our
  // channel.
  private onGuestRtc(f: VoiceRtcFrame, g: string, from: string) {
    const { p2pRoom: room, ch } = f.target
    const now = this.deps.clock.now()
    if (this.onGuestSignal) {
      const hosts = this.hosting().some(h => h.room === room && h.ch === ch)
      if (hosts && this.deps.member(room, from) && this.roster.state(room, from, now)?.ch === ch)
        this.onGuestSignal(room, ch, g, from, f.payload)
      return
    }
    const m = this.mine
    const st = this.guests.state(room, g, now)
    if (!m || room !== m.room || ch !== m.ch || st?.via !== from || st.ch !== ch) return
    if (!this.synced.has(guestVoiceName(g))) return
    void this.media?.onSignal(guestVoiceName(g), f.payload, f.target).catch(() => {})
  }

  private guestRule(room: string, ch: string, via: string, g: string) {
    return this.deps.guest?.(room, ch, via, g) ?? null
  }

  // A bridge says where a guest it seats is. Taken from a bridge the room lets seat guests in a
  // channel a member without roles may join, while the channel's list has room.
  private onGuest(raw: Message, s: Session) {
    const read = readGuestFrame(raw)
    const from = s.remote?.ik
    if ('strike' in read) return s.strike(read.strike)
    if ('unknown' in read) return
    if (!from) return s.strike(unentitled('guest'))
    const f = read.v
    if (!this.allow(s)) return
    const { room, ch } = f
    if (!this.deps.member(room, from) || !this.deps.isVoice(room, ch)) return
    const now = this.deps.clock.now()
    const had = this.guests.state(room, f.g, now)
    if (f.on && !this.guestRule(room, ch, from, f.g)) {
      if (had?.via !== from) return
      this.guests.forget(room, f.g)
      return this.guestsChanged(room)
    }
    const known = had?.ch === ch && had.via === from
    const crowd = this.roster.count(room, ch, now) + this.guests.count(room, ch, now)
    if (f.on && !known && crowd >= this.limits.listMax) return
    if (this.guests.apply(room, f, from, now)) this.guestsChanged(room)
  }

  private guestsChanged(room: string) {
    this.deps.onChange(room)
    if (this.mine?.room === room) this.resync()
  }

  // On a bridge: where guest `g` is, or that it left, to every member of the room who may view
  // the channel.
  announceGuest(f: Omit<GuestFrame, 't' | 'n'>) {
    const frame: GuestFrame = { t: 'gvguest', ...f, n: this.next() }
    for (const s of this.deps.sessions(f.room)) {
      const ik = s.remote?.ik
      if (!ik) continue
      const ok = this.deps.allowed(f.room, f.ch, ik)
      if (ok === true) this.sendTo(s, frame)
      else if (ok !== false) void ok.then(yes => yes && this.sendTo(s, frame)).catch(() => {})
    }
  }

  // On a bridge: one negotiation step of guest `g` to participant `to` of the channel, over the
  // session with the device it is in voice on. False when there is none.
  signalMember(room: string, ch: string, g: string, to: string, payload: RtcPayload) {
    const st = this.roster.state(room, to, this.deps.clock.now())
    if (st?.ch !== ch || !this.deps.member(room, to)) return false
    const s = this.deps.sessionsOf(to).find(x => x.remote?.dk === st.dk)
    if (!s) {
      this.deps.wake?.()
      return false
    }
    this.sendTo(s, { t: 'gvrtc', to, target: { p2pRoom: room, ch }, payload, g })
    return true
  }

  // A participant refused the relays we declare now: we stop trying to connect to it.
  private onRefuse(raw: Message, s: Session) {
    const read = readVoiceRefuse(raw)
    const from = s.remote?.ik
    if ('strike' in read) return s.strike(read.strike)
    if ('unknown' in read) return
    if (!from) return s.strike(unentitled('refuse'))
    const f = read.v
    const m = this.mine
    if (!m || f.room !== m.room || f.ch !== m.ch || !this.deps.member(m.room, from)) return
    if (f.relays.join(',') !== m.plan.declared.join(',') || this.refusedBy.has(from)) return
    this.refusedBy.add(from)
    this.denied(from)
    this.resync()
  }

  // The room's state changed: participants who may no longer view their channel are gone.
  async recheck(room: string) {
    const now = this.deps.clock.now()
    let gone = false
    for (const [ch, iks] of this.roster.channels(room, now))
      for (const ik of iks) {
        const state = this.roster.state(room, ik, now)
        if (!state || state.ch !== ch) continue
        if (
          !this.deps.member(room, ik) ||
          (state.dk && !this.deps.device(room, ik, state.dk)) ||
          !(await this.deps.allowed(room, ch, ik))
        ) {
          const current = this.roster.state(room, ik, this.deps.clock.now())
          if (current?.ch !== ch || current.dk !== state.dk) continue
          this.roster.forget(room, ik, !this.deps.member(room, ik))
          gone = true
        }
      }
    for (const [g, st] of this.guests.all(room, now))
      if (!this.guestRule(room, st.ch, st.via, g)) {
        this.guests.forget(room, g)
        gone = true
      }
    const m = this.mine
    if (
      m?.room === room &&
      (gone || m.limit !== this.userLimit(room, m.ch) || (m.limit > 0 && m.seated.size > m.limit))
    )
      this.resync()
    if (gone) this.deps.onChange(room)
  }

  // Housekeeping: who wasn't heard of within the time to live is gone.
  tick() {
    const now = this.deps.clock.now()
    for (const [k, r] of this.relayed)
      if (now - r.at > this.limits.ttlMs && r.timer === null) this.relayed.delete(k)
    for (const [k, t] of this.told) if (now - t > this.limits.ttlMs) this.told.delete(k)
    for (const room of new Set([...this.roster.prune(now), ...this.guests.prune(now)])) {
      this.deps.onChange(room)
      if (this.mine?.room === room) this.resync()
    }
  }
}
