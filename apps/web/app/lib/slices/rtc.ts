import { callBlock } from '../policy'
import type { AccountSession } from '../client/session'
// Voice channels and calls: the media for them, self audio, and their events.

import type { CallRoute } from '../call_choice'
import { callControl } from '../call_sounds'
import { accountPrompt } from '../features'
import { callMediaChoices } from '../features/switches'
import { hostedSwitches, offHere } from '../place/features'
import { guestVoiceOff, voiceSelf } from '../guest_voice'
import { guestStageOff, stageRestriction } from '../hosted_stage'

import { JoinTracker } from '../negotiation'
import { client } from '../client/client'
import { claimApp, type CallClaim } from '../client/calls'
import { HostedDm, HostedServer } from '../place/place'
import { DENIED_CALL, hidesIp } from '../relays'
import { JoinAborted } from '../rtc'
import { AUDIO_LEFT_OUT } from '../screen'
import { CAN_ALL } from '../channel_perms'
import { allowsAlert, pingToast } from '../notify'
import { inForeground } from '../platform/notifications'
import {
  channelCan,
  channelMask,
  hostedVoiceFull,
  myTimeoutEnds,
  scopeRule,
  userRefFor,
  voiceHushedIn,
  voiceMutedIn,
} from '../selectors'
import { voiceChannelFull } from '../voice_capacity'
import { Refused, refusal } from '../refusal'
import type { RChatState } from '../store_types'
import { NO_CONNECT, NO_VIDEO, TIMED_OUT_CAMERA, TIMED_OUT_SHARE, timedOutLine } from '../timeouts'
import type { CallKind, VoiceMsg, WsEvent } from '../types'
import type { VoiceStageAction } from '../realtime_types'
import { SELF_AUDIO_IDLE, type SelfAudio, toggleDeafenAudio, toggleMicAudio } from '../voice_layout'
import type { SeatAudio } from '../voice_status'
import { defaultViewing } from '../viewing'
import { type GetState, type Handlers, type SetState } from './ctx'
import { cause, logError } from '../log'
import { time } from '../platform/time'
import type { Cancel } from '../clock'

export interface RtcDeps {
  acct: AccountSession
  act: (fn: () => Promise<void>) => Promise<void>
  fail: (e: unknown) => void
  saveCallRoute: (route: CallRoute) => void
}

type MuteMarks = Record<number, string[]>

// The marks of a channel with `username` marked or not.
const marked = (marks: MuteMarks, channelId: number, username: string, on: boolean) => {
  const list = (marks[channelId] ?? []).filter(u => u !== username)
  if (on) list.push(username)
  const next = { ...marks }
  if (list.length) next[channelId] = list
  else delete next[channelId]
  return next
}

// The marks of a channel kept only for `users`, or null when none went.
const keptFor = (marks: MuteMarks, channelId: number, users: string[]): MuteMarks | null => {
  const list = marks[channelId]
  const kept = list?.filter(u => users.includes(u))
  if (!list || kept?.length === list.length) return null
  const next = { ...marks }
  if (kept?.length) next[channelId] = kept
  else delete next[channelId]
  return next
}

type AudioMarks = Record<number, Record<string, SeatAudio>>

const sameAudio = (a: SeatAudio, b: SeatAudio) =>
  a.muted === b.muted &&
  a.deafened === b.deafened &&
  (a.camera === true) === (b.camera === true) &&
  (a.screen === true) === (b.screen === true)

const NO_SEAT_AUDIO: SeatAudio = { muted: false, deafened: false }

// What a seat says about itself, as an event or a snapshot carries it.
const seatSaid = (said: {
  muted?: unknown
  deafened?: unknown
  camera?: unknown
  screen?: unknown
}): SeatAudio => ({
  muted: said.muted === true,
  deafened: said.deafened === true,
  ...(said.camera === true ? { camera: true } : {}),
  ...(said.screen === true ? { screen: true } : {}),
})

// The audio of a channel with what `username` says, kept only when it is not the default.
const withAudio = (
  marks: AudioMarks,
  channelId: number,
  username: string,
  audio: SeatAudio
): AudioMarks => {
  const { [username]: _was, ...rest } = marks[channelId] ?? {}
  const room = sameAudio(audio, NO_SEAT_AUDIO) ? rest : { ...rest, [username]: audio }
  const next = { ...marks }
  if (Object.keys(room).length) next[channelId] = room
  else delete next[channelId]
  return next
}

// What a snapshot room state says about the audio of the people in it, off the default; null
// when it says nothing (a live room state).
const seatsOf = (
  ev: Extract<WsEvent, { type: 'voice_state' }>
): Record<string, SeatAudio> | null => {
  if (!Array.isArray(ev.audio)) return null
  const room: Record<string, SeatAudio> = {}
  for (const a of ev.audio as unknown[]) {
    if (typeof a !== 'object' || a === null) continue
    const { username, muted, deafened, camera, screen } = a as Record<string, unknown>
    if (typeof username !== 'string' || !ev.users.includes(username)) continue
    const said = seatSaid({ muted, deafened, camera, screen })
    if (!sameAudio(said, NO_SEAT_AUDIO)) room[username] = said
  }
  return room
}

// The audio of a channel replaced by what a snapshot says.
const withRoomAudio = (
  marks: AudioMarks,
  channelId: number,
  room: Record<string, SeatAudio>
): AudioMarks => {
  const next = { ...marks }
  if (Object.keys(room).length) next[channelId] = room
  else delete next[channelId]
  return next
}

// The audio of a channel kept only for `users`, or null when none went.
const audioFor = (marks: AudioMarks, channelId: number, users: string[]): AudioMarks | null => {
  const room = marks[channelId]
  if (!room) return null
  const kept = Object.entries(room).filter(([u]) => users.includes(u))
  if (kept.length === Object.keys(room).length) return null
  const next = { ...marks }
  if (kept.length) next[channelId] = Object.fromEntries(kept)
  else delete next[channelId]
  return next
}

// How long a change of your own mic or sound waits, so a burst of toggles goes as one.
export const AUDIO_SEND_MS = 250

// A room closed by a local viewing choice keeps its people out of this client.
export const rosterClosed = (
  s: RChatState,
  server: string,
  channelId: number,
  viewing = defaultViewing
) => {
  const target = viewing.instanceTarget(s, server, channelId)
  return !!target && !viewing.canView(target)
}

const without = <T>(map: Record<number, T>, gone: (channelId: number) => boolean) => {
  const ids = Object.keys(map).filter(id => gone(Number(id)))
  if (!ids.length) return null
  const next = { ...map }
  for (const id of ids) delete next[Number(id)]
  return next
}

// The voice rosters, their servers and marks without the rooms `gone` picks: only the maps that
// change.
export const withoutVoiceRooms = (
  s: Pick<RChatState, 'voiceUsers' | 'voiceServers' | 'voiceMuted' | 'voiceHushed' | 'voiceAudio'> &
    Partial<Pick<RChatState, 'voiceStage'>>,
  gone: (channelId: number) => boolean
): Partial<RChatState> => {
  const maps = {
    voiceUsers: without(s.voiceUsers, gone),
    voiceServers: without(s.voiceServers, gone),
    voiceMuted: without(s.voiceMuted, gone),
    voiceHushed: without(s.voiceHushed, gone),
    voiceAudio: without(s.voiceAudio, gone),
    voiceStage: without(s.voiceStage ?? {}, gone),
  }
  return Object.fromEntries(Object.entries(maps).filter(([, map]) => map !== null))
}

// A channel's voice members, replaced by the server's list; muted marks go with members who left.
export const applyVoiceState = (
  s: RChatState,
  ev: Extract<WsEvent, { type: 'voice_state' }>
): Partial<RChatState> => {
  const voiceUsers = { ...s.voiceUsers }
  const voiceServers = { ...s.voiceServers }
  if (ev.users.length) {
    voiceUsers[ev.channel_id] = ev.users
    voiceServers[ev.channel_id] = ev.server
  } else {
    delete voiceUsers[ev.channel_id]
    delete voiceServers[ev.channel_id]
  }
  const voiceMuted = keptFor(s.voiceMuted, ev.channel_id, ev.users)
  const voiceHushed = keptFor(s.voiceHushed, ev.channel_id, ev.users)
  const voiceStage =
    !ev.users.length && s.voiceStage?.[ev.channel_id]
      ? without(s.voiceStage, id => id === ev.channel_id)
      : null
  const seats = seatsOf(ev)
  const voiceAudio = seats
    ? withRoomAudio(s.voiceAudio, ev.channel_id, seats)
    : audioFor(s.voiceAudio, ev.channel_id, ev.users)
  return {
    voiceUsers,
    voiceServers,
    ...(voiceStage ? { voiceStage } : {}),
    ...(voiceMuted ? { voiceMuted } : {}),
    ...(voiceHushed ? { voiceHushed } : {}),
    ...(voiceAudio ? { voiceAudio } : {}),
  }
}

// The call a call_state names: cleared when it ended, else its phase, with the answer time kept.
export const applyCallState = (
  s: RChatState,
  ev: Extract<WsEvent, { type: 'call_state' }>
): Partial<RChatState> => {
  if (ev.state === 'ended') return s.call?.dmId === ev.dm_id ? { call: null } : {}
  const prev = s.call
  const since =
    ev.state !== 'active'
      ? null
      : typeof ev.answered_at === 'number'
        ? ev.answered_at
        : prev?.dmId === ev.dm_id && prev.since !== null
          ? prev.since
          : Math.floor(time().now() / 1000)
  return {
    call: {
      dmId: ev.dm_id,
      dmUsers: ev.dm_users,
      state: ev.state,
      from: ev.from,
      kind: ev.kind,
      video: ev.video === true,
      since,
      relays: Array.isArray(ev.relays) ? ev.relays : [],
    },
  }
}

export const rtcSlice = (set: SetState, get: GetState, deps: RtcDeps) => {
  const { acct } = deps
  const { rtc, files: p2p, relays: relayBook } = acct
  const home = acct.conn
  const { sessionMark } = acct.lifetime
  const { act, fail, saveCallRoute } = deps

  // The P2P call whose relays the caller is asking about, so a repeated state asks once.
  let dialing: string | null = null

  // An active P2P call names its id and the peer id of both tabs. The tab that started or
  // accepted it binds to the other side: the caller dials, the callee answers only that peer.
  const bindP2pCall = (me: string, ev: Extract<WsEvent, { type: 'call_state' }>) => {
    const mine = ev.peers?.find(p => p.user === me)
    if (!p2p.mediaActive() || !mine || mine.peer_id !== p2p.peerId()) return
    const other = ev.peers?.find(p => p.user !== me)
    if (!other || !ev.call_id) {
      set(s => ({ p2pCallFailed: { ...s.p2pCallFailed, [ev.dm_id]: acct.time.now() } }))
      fail(new Error('This P2P call cannot connect: the other side uses an older app'))
      return
    }
    if (get().p2pCallFailed[ev.dm_id] !== undefined)
      set(s => {
        const { [ev.dm_id]: _gone, ...rest } = s.p2pCallFailed
        return { p2pCallFailed: rest }
      })
    const dial = ev.from === me
    const binding = { callId: ev.call_id, peer: other.peer_id, dial }
    if (!dial) {
      p2p.bind(binding)
      return
    }
    // The caller asks about the callee's relays before it connects; the callee asked about the
    // caller's when it accepted.
    if (dialing === binding.callId) return
    dialing = binding.callId
    const theirs = (ev.relays ?? []).filter(r => r.user !== me).flatMap(r => r.hosts)
    const plan = p2p.callPlan()
    const asked = plan && hidesIp(plan) ? Promise.resolve(null) : relayBook.consent(theirs)
    void asked.then(denied => {
      if (dialing !== binding.callId) return
      dialing = null
      const call = get().call
      if (call?.dmId !== ev.dm_id || call.state !== 'active' || !p2p.mediaActive()) return
      if (denied !== null) {
        get().hangupCall()
        fail(new Error(DENIED_CALL))
        return
      }
      if (p2p.bind(binding)) p2p.dial()
    })
  }
  const joins = new JoinTracker()
  let lease: CallClaim | null = null
  type Attempt = {
    dmId: number
    from: string
    kind: CallKind
    video: boolean
    confirmed: boolean
    id: number | null
    ack: 'ringing' | 'active'
    missed?: boolean
    ended?: boolean
  }
  let nextId = 0
  let attempt: Attempt | null = null
  // Only active P2P events have a call_id. The socket reports each successful
  // start with ringing before active/ended, including starts hung up locally.
  let onWire: Attempt | null = null
  // Plain refusals have no request ID. Keep one DM request on the wire, and
  // let only the current claim start capture after the previous call settles.
  let wake: (() => void) | null = null
  const wakeWaiting = () => {
    const resume = wake
    wake = null
    resume?.()
  }
  const resetCallEvents = () => {
    onWire = null
    wakeWaiting()
  }
  const showsAttempt = (dm: Attempt, call: RChatState['call']) =>
    call?.dmId === dm.dmId && call.from === dm.from && call.kind === dm.kind
  const matches = (a: Attempt, ev: Extract<WsEvent, { type: 'call_state' }>) =>
    a.dmId === ev.dm_id &&
    a.from === ev.from &&
    a.kind === ev.kind &&
    (ev.video === undefined || a.video === ev.video)
  const release = (kind?: 'hostedServer' | 'hostedDm') => {
    if (kind && lease?.place.kind !== kind) return
    lease?.release()
    dialing = null
    lease = null
    attempt = null
    wakeWaiting()
  }
  const captureAborted = (claim: CallClaim, error: unknown) => {
    if (!claim.current()) return true
    if (!(error instanceof JoinAborted)) return false
    release(claim.place.kind === 'hostedServer' ? 'hostedServer' : 'hostedDm')
    return true
  }
  const acquire = async (place: HostedServer | HostedDm, dm?: Attempt, valid = () => true) => {
    const kind = place.kind
    // A newer join can supersede a capture that has not joined a channel yet.
    if (kind === 'hostedServer' && lease?.place.kind === kind && !get().voice)
      release('hostedServer')
    const at = sessionMark()
    const previous = client.calls.current()
    const audio = get().selfAudio
    const next = await client.calls.request(
      { place },
      () => {
        if (kind === 'hostedServer') {
          if (get().voice && home.ws.sendVoice({ type: 'voice_leave' })) joins.left()
          endVoiceMedia()
        } else if (dm && attempt === dm) {
          if (dm.id) home.ws.sendVoice({ type: 'call_leave', dm_id: dm.dmId })
          if (showsAttempt(dm, get().call)) set({ call: null })
          endCallMedia(dm)
        }
      },
      () => at === sessionMark() && valid()
    )
    if (!next?.current()) return null
    if (previous?.account === acct) set({ selfAudio: audio })
    if (dm && onWire?.missed) {
      resetCallEvents()
      home.ws.reconnectAfterGap()
    }
    lease = next
    attempt = dm ?? null
    if (dm && onWire) {
      await new Promise<void>(resolve => {
        wake = resolve
      })
      if (!next.current()) return null
    }
    const opening = dm && home.ws.afterGap()
    if (opening) {
      const ready = await opening
      if (!next.current()) return null
      if (!ready) {
        release(kind)
        throw new Error('Not connected')
      }
    }
    if (!valid()) {
      release(kind)
      return null
    }
    return next
  }

  // Muted in the voice channel you are in: by the server (a timeout, or no Speak there), by
  // your own clock, by a hosted stage audience gate, or by what you hold in the channel; in a
  // P2P room's voice channel, by the room's timeout of you.
  const stageMuted = (s: RChatState, id = s.voice?.channelId, user = voiceSelf(s)) => {
    if (id === undefined || user === null) return false
    return stageRestriction(s.voiceStage[id], user) !== null
  }
  const forcedMute = () => {
    const s = get()
    const claim = client.calls.current()
    if (claim?.account === acct && claim.place.kind === 'p2pRoom')
      return claim.place.app.p2pVoice.timedOut()
    if (stageMuted(s)) return true
    if (!s.voice || !s.me) return false
    return (
      voiceMutedIn(s, s.voice.channelId).includes(s.me.username) ||
      myTimeoutEnds(s, s.voice.server) !== null ||
      !voiceCan().speak
    )
  }

  // What you hold in the voice channel you are in.
  const voiceCan = () => {
    const s = get()
    return s.voice ? channelCan(s, s.voice.server, s.voice.channelId) : CAN_ALL
  }

  // Whether a timeout mutes you there: one your clock knows, or a mute the server lists while
  // you hold Speak.
  const timedOutInVoice = () => {
    const s = get()
    if (!s.voice || !s.me) return false
    return (
      myTimeoutEnds(s, s.voice.server) !== null ||
      (voiceMutedIn(s, s.voice.channelId).includes(s.me.username) && voiceCan().speak)
    )
  }

  // Whether your camera and screen stay off there: a timeout, or no Video in the channel.
  const sightless = () => timedOutInVoice() || stageMuted(get()) || !voiceCan().video

  // Muted for everyone by staff in the voice channel you are in, as a guest.
  const staffMuted = () => {
    const s = get()
    const self = voiceSelf(s)
    return s.voice !== null && self !== null && voiceHushedIn(s, s.voice.channelId).includes(self)
  }

  // Also stops your camera and screen share while a timeout mutes you in voice.
  const peerMedia = () => {
    const claim = client.calls.current()
    if (claim?.account === acct) return claimApp(claim)
  }
  const audioLeftOut = () =>
    rtc.audioNote || p2p.audioNote || (peerMedia()?.callRtc.audioNote ?? false)
  // Runs a step that starts or swaps a share, and tells the sharer when it left the system's
  // audio out.
  const sharing = (step: () => Promise<void>) =>
    act(async () => {
      const told = audioLeftOut()
      await step()
      if (!told && audioLeftOut()) get().showToast(AUDIO_LEFT_OUT)
    })
  const applyMedia = (s: RChatState) => {
    const v = s.voice
    if (rtc.active())
      rtc.setMediaChoices(callMediaChoices(hostedSwitches(s, v?.server ?? null, v?.channelId)))
    if (p2p.mediaActive()) p2p.setMediaChoices(callMediaChoices(hostedSwitches(s, null)))
  }
  const applyMic = () => {
    applyMedia(get())
    const forced = forcedMute()
    const peerVoice = peerMedia()?.p2pVoice
    const unheard = peerVoice !== undefined && peerVoice.active() && !peerVoice.speaks()
    const blocked = forced || staffMuted() || unheard
    const muted = get().selfAudio.muted || blocked
    if (rtc.active() && rtc.muted !== muted) rtc.setMuted(muted)
    if (p2p.mediaActive() && p2p.muted !== muted) p2p.setMuted(muted)
    const callRtc = peerMedia()?.callRtc
    if (callRtc?.active() && callRtc.muted !== muted) callRtc.setMuted(muted)
    if (sightless() && rtc.active()) {
      void rtc.camera(false)
      void rtc.share(false)
    }
    if (callRtc?.active() && (forced || (peerVoice?.active() && !peerVoice.shows()))) {
      void callRtc.camera(false)
      void callRtc.share(false)
    }
    return !blocked
  }

  // Our own mic and sound against what the room's roster says about our seat. While the server
  // lists us, a difference is told once (`audioAsked`), and again only once the room or what it
  // says about us changed. A change here waits a moment first, so a burst of toggles goes as one.
  let audioTimer: Cancel | null = null
  let audioAsked: SeatAudio | null = null
  const seatAudio = (): SeatAudio => {
    const { muted, deafened } = get().selfAudio
    return seatSaid({ muted, deafened, camera: rtc.videoTrack !== null, screen: rtc.sharing })
  }
  const reconcileAudio = () => {
    const s = get()
    const self = voiceSelf(s)
    if (!s.voice || !voiceListed || self === null || audioTimer !== null) return
    if (!(s.voiceUsers[s.voice.channelId] ?? []).includes(self)) return
    const heard = s.voiceAudio[s.voice.channelId]?.[self] ?? NO_SEAT_AUDIO
    const audio = seatAudio()
    if (sameAudio(heard, audio) || (audioAsked && sameAudio(audioAsked, audio))) return
    if (home.ws.sendVoice({ type: 'voice_audio', ...audio })) audioAsked = audio
  }
  // The camera or the share of our seat went on or off: the roster hears it like our audio.
  let shown = { camera: false, screen: false }
  const noteShown = () => {
    const now = { camera: rtc.videoTrack !== null, screen: rtc.sharing }
    if (now.camera === shown.camera && now.screen === shown.screen) return
    shown = now
    queueAudio()
  }
  const queueAudio = () => {
    audioAsked = null
    if (audioTimer === null && get().voice)
      audioTimer = acct.time.after(AUDIO_SEND_MS, () => {
        audioTimer = null
        reconcileAudio()
      })
  }

  // P2P server voice says it in its own frames.
  const p2pVoiceAudio = () => {
    const claim = client.calls.current()
    if (claim?.account === acct && claim.place.kind === 'p2pRoom')
      claim.place.app.p2pVoice.audioChanged()
  }

  // After a change to what you hold in the voice channel you are in (new server details, your
  // roles or your membership): the mic, camera and share follow it.
  const followVoiceRights = (s: RChatState, prev: RChatState) => {
    const v = s.voice
    if (s.settings.sfu !== prev.settings.sfu || s.instance?.sfu !== prev.instance?.sfu)
      rtc.refreshTransport()
    if (
      s.settings !== prev.settings ||
      v !== prev.voice ||
      (v && s.servers[v.server] !== prev.servers[v.server])
    )
      applyMedia(s)
    if (!v || prev.voice?.server !== v.server || prev.voice.channelId !== v.channelId) return
    if (
      s.servers === prev.servers &&
      s.me === prev.me &&
      s.members === prev.members &&
      s.memberInfo === prev.memberInfo
    )
      return
    if (channelMask(s, v.server, v.channelId) !== channelMask(prev, v.server, v.channelId))
      applyMic()
  }

  const setSelfAudio = (selfAudio: SelfAudio) => {
    set({ selfAudio })
    const canSpeak = applyMic()
    queueAudio()
    p2pVoiceAudio()
    return canSpeak
  }

  const endRtc = () => {
    resetCallEvents()
    if (!lease && !get().voice && !get().call) return
    release()
    rtc.leave()
    joins.reset()
    p2p.endMedia()
    set(s => ({
      selfAudio: SELF_AUDIO_IDLE,
      ...(s.voice || s.call ? { voice: null, call: null } : {}),
    }))
  }

  // A resync can stand in for a lost ringing, refusal or end event. An older
  // socket cannot identify which call a later plain refusal belonged to.
  const recoverCallHistory = () => {
    const call = get().call
    if (!attempt && call?.state === 'ringing') {
      home.ws.sendVoice({ type: 'call_decline', dm_id: call.dmId })
      set({ call: null })
    }
    if (!onWire) return
    if (!attempt && lease?.place.kind === 'hostedServer') {
      onWire.missed = true
      return
    }
    const interrupted = attempt !== null
    endRtc()
    home.ws.reconnectAfterGap()
    if (interrupted) fail(new Error('Call connection interrupted. Try calling again.'))
  }

  const endVoiceMedia = () => {
    release('hostedServer')
    rtc.leave()
    set({ voice: null, selfAudio: SELF_AUDIO_IDLE })
  }

  const endCallMedia = (owner: Attempt) => {
    if (owner !== attempt || lease?.place.kind !== 'hostedDm') return
    release('hostedDm')
    if (owner.kind === 'p2p') p2p.endMedia()
    else rtc.leave()
    get().e2eeCallEnd()
    set({ selfAudio: SELF_AUDIO_IDLE })
  }

  const abandonMedia = () => {
    release()
    const { voice, call, me } = get()
    const ours = call !== null && (call.state === 'active' || call.from === me?.username)
    if (voice && home.ws.sendVoice({ type: 'voice_leave' })) joins.left()
    if (ours) home.ws.sendVoice({ type: 'call_leave', dm_id: call.dmId })
    rtc.leave()
    get().e2eeCallEnd()
    p2p.endMedia()
    set({ voice: null, selfAudio: SELF_AUDIO_IDLE, ...(ours ? { call: null } : {}) })
  }

  // Sends a voice or call message once the media is up; when the socket is down it drops it again.
  const sendOrAbandon = (msg: VoiceMsg) => {
    if (attempt && (msg.type === 'call_start' || msg.type === 'call_accept')) {
      const id = ++nextId
      if (home.ws.sendVoice({ ...msg, attempt_id: id })) {
        attempt.id = id
        onWire = attempt
        return
      }
    } else if (home.ws.sendVoice(msg)) return
    abandonMedia()
    throw new Error('Not connected')
  }

  const ownsCall = (call: RChatState['call']) =>
    !!attempt && showsAttempt(attempt, call) && !!lease?.current()

  const caller = () => {
    const { me, guest, call, settings } = get()
    if (guest || !me) throw new Error(`${accountPrompt(settings)} to start calls`)
    const line = callBlock(get())
    if (line) throw new Error(line)
    if (call && !ownsCall(call)) throw new Error('Already in a call')
    return me
  }

  const endCall = (type: 'call_decline' | 'call_leave') => {
    const { call } = get()
    if (call) home.ws.sendVoice({ type, dm_id: call.dmId })
    else if (attempt?.id) home.ws.sendVoice({ type, dm_id: attempt.dmId })
    if (attempt && (!call || showsAttempt(attempt, call))) endCallMedia(attempt)
    set({ call: null })
  }

  let endedVoice: number | null = null
  // Whether the server has listed us in the room we last joined. Until it has,
  // a voice_state without us predates our join and is not a removal.
  let voiceListed = false
  const bindMedia = () => {
    rtc.onChange = () => {
      set(s => ({ rtcTick: s.rtcTick + 1 }))
      noteShown()
    }
    rtc.heardMuted = user => {
      const s = get()
      return (
        !!s.voice &&
        (stageMuted(s, s.voice.channelId, user) ||
          s.voiceAudio[s.voice.channelId]?.[user]?.muted === true)
      )
    }
    p2p.onChange = () => set(s => ({ rtcTick: s.rtcTick + 1 }))
    p2p.onError = message => fail(new Error(message))
    return () => {
      rtc.onChange = p2p.onChange = p2p.onError = () => {}
      rtc.heardMuted = () => false
    }
  }
  const actions: Pick<
    RChatState,
    | 'joinVoice'
    | 'leaveVoice'
    | 'toggleMute'
    | 'toggleDeafen'
    | 'applyMic'
    | 'toggleCamera'
    | 'toggleShare'
    | 'changeShare'
    | 'canStartCall'
    | 'startCall'
    | 'startP2pCall'
    | 'setCallRoute'
    | 'acceptCall'
    | 'declineCall'
    | 'hangupCall'
    | 'callLinks'
    | 'stageAction'
  > = {
    callLinks: (dmId, links) => {
      if (get().call?.dmId === dmId && rtc.active()) rtc.relink(links)
    },
    stageAction: (channelId, action: VoiceStageAction) => {
      home.ws.sendVoice({ type: 'voice_stage', channel_id: channelId, action })
    },
    joinVoice: (server, channelId) =>
      act(async () => {
        const { voice, settings } = get()
        const self = voiceSelf(get())
        const off =
          guestStageOff(get(), channelId) ??
          callBlock(get()) ??
          offHere(hostedSwitches(get(), server), 'calls')
        if (off) throw new Error(off)
        if (self === null) throw new Error(`${accountPrompt(settings)} to join voice`)
        const ends = myTimeoutEnds(get(), server)
        if (ends !== null) throw new Error(timedOutLine(ends))
        await get().openChannel(server, channelId)
        const view = get().view
        if (view?.kind !== 'channel' || view.channelId !== channelId || view.server !== server)
          return
        home.ws.ensureConnected()
        const shut = guestStageOff(get(), channelId) ?? guestVoiceOff(get(), server)
        if (shut !== null) throw new Error(shut)
        if (voice?.channelId === channelId) return
        if (!channelCan(get(), server, channelId).connect) throw new Error(NO_CONNECT)
        const full = () => hostedVoiceFull(get(), server, channelId)
        if (full()) throw voiceChannelFull()
        const claim = await acquire(
          HostedServer.open(acct, server),
          undefined,
          () => get().view === view && !guestStageOff(get(), channelId) && !full()
        )
        if (!claim?.current()) {
          if (get().view === view && full()) throw voiceChannelFull()
          return
        }
        const at = sessionMark()
        try {
          p2p.endMedia()
          await rtc.join(self, { channelId }, get().selfAudio.muted || stageMuted(get(), channelId))
          if (!claim.current()) return
          if (get().view !== view) {
            endVoiceMedia()
            return
          }
          if (full()) throw voiceChannelFull()
          const nowClosed = guestStageOff(get(), channelId)
          if (nowClosed) throw new Error(nowClosed)
          if (stageMuted(get(), channelId)) {
            set({ selfAudio: { ...get().selfAudio, muted: true, restoreMute: true } })
          }
        } catch (e) {
          if (captureAborted(claim, e)) return
          if (at === sessionMark()) abandonMedia()
          throw e
        }
        // The join says our audio; until the server lists us, nothing else needs to.
        const audio = seatAudio()
        sendOrAbandon({ type: 'voice_join', channel_id: channelId, ...audio })
        audioAsked = audio
        joins.joined(channelId, (get().voiceUsers[channelId] ?? []).includes(self))
        voiceListed = false
        set({ voice: { server, channelId }, call: null })
        applyMic()
      }),

    leaveVoice: () => {
      if (home.ws.sendVoice({ type: 'voice_leave' })) joins.left()
      endVoiceMedia()
    },

    toggleMute: () => {
      if (stageMuted(get())) return
      const next = toggleMicAudio(get().selfAudio)
      if (setSelfAudio(next)) callControl(acct, next.muted ? 'mute' : 'unmute')
    },

    toggleDeafen: () => {
      const next = toggleDeafenAudio(get().selfAudio)
      setSelfAudio(next)
      callControl(acct, next.deafened ? 'deafen' : 'undeafen')
    },
    applyMic,
    toggleCamera: () =>
      act(async () => {
        const owner = client.calls.current()
        if (owner?.account === acct) {
          if (owner.place.kind === 'p2pRoom') return await owner.place.app.p2pVoice.camera()
          if (owner.place.kind === 'p2pDm') return await owner.place.app.p2pCall.camera()
        }
        if (attempt?.kind === 'p2p') return await p2p.toggleCamera()
        const on = rtc.videoTrack === null
        if (on && (stageMuted(get()) || !voiceCan().video)) throw new Error(NO_VIDEO)
        if (on && timedOutInVoice()) throw new Error(TIMED_OUT_CAMERA)
        await rtc.camera(on)
      }),
    toggleShare: () =>
      sharing(async () => {
        const owner = client.calls.current()
        if (owner?.account === acct) {
          if (owner.place.kind === 'p2pRoom') return await owner.place.app.p2pVoice.share()
          if (owner.place.kind === 'p2pDm') return await owner.place.app.p2pCall.share()
        }
        if (attempt?.kind === 'p2p') return await p2p.toggleShare()
        const on = !rtc.sharing
        if (on && (stageMuted(get()) || !voiceCan().video)) throw new Error(NO_VIDEO)
        if (on && timedOutInVoice()) throw new Error(TIMED_OUT_SHARE)
        await rtc.share(on)
      }),
    changeShare: () =>
      sharing(async () => {
        const owner = client.calls.current()
        if (owner?.account === acct) {
          if (owner.place.kind === 'p2pRoom') return await owner.place.app.p2pVoice.changeShare()
          if (owner.place.kind === 'p2pDm') return await owner.place.app.p2pCall.changeShare()
        }
        if (attempt?.kind === 'p2p') return await p2p.changeShare()
        await rtc.changeShare()
      }),

    canStartCall: dmId => {
      if (callBlock(get())) return false
      const { call } = get()
      return !call || (call.dmId !== dmId && ownsCall(call))
    },
    startCall: (dmId, video, mode) =>
      act(async () => {
        const me = caller()
        const choice = get().e2eeCallChoice(dmId)
        if (mode === 'encrypted' && choice === null)
          throw new Error("Encrypted calls aren't available in this DM")
        const off = video && offHere(hostedSwitches(get(), null), 'video')
        if (off) throw new Error(off)
        const claim = await acquire(HostedDm.open(acct, dmId), {
          dmId,
          from: me.username,
          kind: 'rtc',
          video,
          confirmed: false,
          id: null,
          ack: 'ringing',
        })
        if (!claim?.current()) return
        const at = sessionMark()
        let placed: Awaited<ReturnType<RChatState['e2eeCallPlace']>> = null
        try {
          p2p.endMedia()
          if (choice) placed = await get().e2eeCallPlace(dmId, mode ?? choice)
          if (!claim.current()) return
          if (choice && (mode ?? choice) === 'encrypted' && !placed?.links.keys)
            throw new Error('Waiting for encryption keys')
          await rtc.join(me.username, { dmId }, get().selfAudio.muted, placed?.links ?? null)
          applyMic()
          if (!claim.current()) return
          if (video && !(await rtc.camera(true))) {
            if (claim.current()) abandonMedia()
            return
          }
        } catch (e) {
          if (captureAborted(claim, e)) return
          if (at === sessionMark()) abandonMedia()
          throw e
        }
        if (!claim.current() || at !== sessionMark()) return
        sendOrAbandon({ type: 'call_start', dm_id: dmId, video })
        void placed?.sendOffer()
        set({ voice: null })
      }),

    startP2pCall: (dmId, video, relay) =>
      act(async () => {
        const me = caller()
        const off = video && offHere(hostedSwitches(get(), null), 'video')
        if (off) throw new Error(off)
        const at = sessionMark()
        const plan = await relayBook.check(relay ?? relayBook.prefs.choice)
        if (at !== sessionMark()) return
        const claim = await acquire(HostedDm.open(acct, dmId), {
          dmId,
          from: me.username,
          kind: 'p2p',
          video,
          confirmed: false,
          id: null,
          ack: 'ringing',
        })
        if (!claim?.current()) return
        try {
          rtc.leave()
          await p2p.startMedia(get().selfAudio.muted)
          if (!claim.current()) {
            if (client.calls.current()?.account !== acct) p2p.endMedia()
            return
          }
          p2p.setCallIce(plan)
          applyMic()
          if (video) {
            await p2p.toggleCamera()
            if (!p2p.camOn) {
              if (claim.current()) abandonMedia()
              return
            }
          }
        } catch (e) {
          if (claim.current() && at === sessionMark()) abandonMedia()
          throw e
        }
        if (!claim.current() || at !== sessionMark()) return
        sendOrAbandon({
          type: 'call_start',
          dm_id: dmId,
          p2p: true,
          video,
          peer_id: p2p.peerId(),
          ...(plan.declared.length ? { relays: plan.declared } : {}),
        })
        set({ voice: null })
      }),

    setCallRoute: saveCallRoute,

    acceptCall: () =>
      act(async () => {
        const { me, call } = get()
        if (!me || !call || call.state !== 'ringing') return
        const off = callBlock(get())
        if (off) throw new Error(off)
        let plan: Awaited<ReturnType<typeof relayBook.check>> | null = null
        if (call.kind === 'p2p') {
          const theirs = (call.relays ?? [])
            .filter(r => r.user !== me.username)
            .flatMap(r => r.hosts)
          const mine = await relayBook.check(relayBook.prefs.choice)
          plan = mine
          if (!hidesIp(mine) && (await relayBook.consent(theirs)) !== null) {
            if (get().call === call) get().declineCall()
            throw new Error(DENIED_CALL)
          }
          if (get().call !== call) return
        }
        const ringingNow = () => get().call === call
        const accepting: Attempt = { ...call, confirmed: false, id: null, ack: 'active' }
        const claim = await acquire(HostedDm.open(acct, call.dmId), accepting, ringingNow)
        if (!claim?.current()) return
        let answered: Awaited<ReturnType<RChatState['e2eeCallAnswer']>> | null = null
        try {
          if (call.kind === 'p2p') {
            rtc.leave()
            await p2p.startMedia(get().selfAudio.muted)
            if (!claim.current()) return
            p2p.setCallIce(plan)
          } else {
            p2p.endMedia()
            answered = await get().e2eeCallAnswer(call.dmId)
            if (!claim.current()) return
            await rtc.join(me.username, { dmId: call.dmId }, get().selfAudio.muted, answered.links)
          }
          applyMic()
        } catch (e) {
          if (captureAborted(claim, e)) return
          abandonMedia()
          throw e
        }
        if (!claim.current()) return
        if (!ringingNow()) {
          endCallMedia(accepting)
          return
        }
        if (call.kind === 'p2p') p2p.expectCall()
        sendOrAbandon(
          call.kind === 'p2p'
            ? {
                type: 'call_accept',
                dm_id: call.dmId,
                peer_id: p2p.peerId(),
                ...(plan?.declared.length ? { relays: plan.declared } : {}),
              }
            : { type: 'call_accept', dm_id: call.dmId }
        )
        void answered?.sendAnswer()
        set({ voice: null })
      }),

    declineCall: () => endCall('call_decline'),

    hangupCall: () => endCall('call_leave'),
  }

  const handlers = {
    voice_state: ev => {
      set(s =>
        applyVoiceState(
          s,
          rosterClosed(s, ev.server, ev.channel_id, acct.viewing) ? { ...ev, users: [] } : ev
        )
      )
      const { voice } = get()
      const self = voiceSelf(get())
      if (self === null) return
      const listing = joins.state(ev.channel_id, ev.users.includes(self))
      if (voice?.channelId === ev.channel_id) {
        if (listing === 'listed') {
          if (voiceListed) audioAsked = null
          voiceListed = true
          rtc.sync(ev.users)
          reconcileAudio()
        } else if (listing === 'absent' && voiceListed) {
          endedVoice = ev.channel_id
          endVoiceMedia()
        }
      }
    },

    voice_muted: ev => {
      if (!rosterClosed(get(), ev.server, ev.channel_id, acct.viewing))
        set(s =>
          ev.staff === true
            ? { voiceHushed: marked(s.voiceHushed, ev.channel_id, ev.username, ev.muted) }
            : { voiceMuted: marked(s.voiceMuted, ev.channel_id, ev.username, ev.muted) }
        )
      applyMic()
    },

    voice_audio: ev => {
      if (rosterClosed(get(), ev.server, ev.channel_id, acct.viewing)) return
      const audio = seatSaid(ev)
      set(s => ({ voiceAudio: withAudio(s.voiceAudio, ev.channel_id, ev.username, audio) }))
      if (get().voice?.channelId !== ev.channel_id) return
      if (ev.username === voiceSelf(get())) {
        audioAsked = null
        reconcileAudio()
      } else rtc.noteMuted(ev.username, audio.muted)
    },

    voice_stage: ev => {
      if (rosterClosed(get(), ev.server, ev.channel_id, acct.viewing)) return
      const before = get()
      set(s => ({ voiceStage: { ...s.voiceStage, [ev.channel_id]: ev.stage } }))
      if (before.voice?.channelId !== ev.channel_id || before.voice.server !== ev.server) return
      if (guestStageOff(get(), ev.channel_id)) {
        get().leaveVoice()
        return
      }
      // A promotion or the end of the stage must never open a listener's mic.
      if (stageMuted(before) || stageMuted(get())) {
        const audio = get().selfAudio
        if (!audio.muted || (audio.deafened && !audio.restoreMute)) {
          setSelfAudio({ ...audio, muted: true, restoreMute: true })
          return
        }
      }
      applyMic()
    },

    call_state: ev => {
      const { me } = get()
      if (!me) return
      const owner = onWire && !onWire.ended && matches(onWire, ev) ? onWire : null
      if (owner) {
        if (ev.state === owner.ack) owner.confirmed = true
        if (ev.state === 'ended') {
          if (owner.ack === 'active' && !owner.confirmed) owner.ended = true
          else if (owner.confirmed) resetCallEvents()
        }
        if (owner !== attempt) return
      }
      if (ev.state === 'ended') {
        if (get().e2ee.call?.dm === ev.dm_id) get().e2eeCallEnd()
        if (get().call?.dmId === ev.dm_id) dialing = null
        if (attempt && (attempt.confirmed || attempt.ack === 'active') && matches(attempt, ev))
          endCallMedia(attempt)
        if (get().call?.dmId === ev.dm_id) set(s => applyCallState(s, ev))
        return
      }
      if (!get().dms.some(d => d.id === ev.dm_id))
        void get()
          .ensureDms([ev.dm_id])
          .catch(() => {})
      const previous = get().call
      set(s => applyCallState(s, ev))
      const current = get()
      if (
        ev.state === 'ringing' &&
        ev.from !== me.username &&
        ev.dm_users.includes(me.username) &&
        !(previous?.state === 'ringing' && previous.dmId === ev.dm_id) &&
        !current.blocked[ev.from] &&
        !inForeground() &&
        allowsAlert(current.notifyPrefs, 'calls', acct.time.now()) &&
        pingToast(scopeRule(current, { kind: 'dm', id: ev.dm_id }))
      ) {
        const actor = userRefFor(current, ev.from)
        current.alertFrom({
          key: `call:${ev.dm_id}`,
          actor,
          action: ev.video ? 'is video calling you' : 'is calling you',
          body: '',
          server: null,
          channel: null,
          dm: true,
          message: true,
          name: actor.display_name,
          generic: 'Incoming call',
          go: () => get().openDm(ev.dm_id),
        })
      }
      if (ev.state !== 'active') return
      if (ev.kind === 'rtc') {
        rtc.sync(ev.dm_users)
        return
      }
      bindP2pCall(me.username, ev)
    },

    rtc_signal: ev => {
      if (voiceSelf(get()) === ev.to)
        rtc
          .onSignal(ev.from, ev.payload, { channelId: ev.channel_id, dmId: ev.dm_id })
          .catch((e: unknown) => logError('rtc signal', cause(e)))
    },

    voice_ended: ev => {
      const { voice } = get()
      const self = voiceSelf(get())
      const mine = self !== null && (ev.dm_users?.includes(self) ?? false)
      if (mine && ev.channel_id !== null && voice?.channelId === ev.channel_id) endVoiceMedia()
      const endedChannel = ev.channel_id !== null && ev.channel_id === endedVoice
      if (endedChannel) endedVoice = null
      if (endedChannel || mine) fail(new Error(ev.reason))
    },

    guest_name: ev => set({ guestVoiceName: ev.name }),

    error: ev => {
      fail(ev.reason ? new Refused(refusal(ev.message, ev.reason)) : new Error(ev.message))
      const { request } = ev
      if (request?.type === 'other') return
      if (request?.type === 'call' || !request) {
        if (
          !request &&
          ['No such call', 'No shared voice session', 'Signal too large'].includes(ev.message)
        )
          return
        const acceptOnly = ev.message === 'No incoming call'
        const owner = onWire
        if (
          owner &&
          (request
            ? owner.id === request.attempt_id
            : !owner.confirmed && (!acceptOnly || owner.ack === 'active'))
        ) {
          resetCallEvents()
          endCallMedia(owner)
          return
        }
        if (request || acceptOnly) return
      }
      const { voice, voiceUsers } = get()
      if (!voice || lease?.place.kind !== 'hostedServer') return
      if (request && voice.channelId !== request.channel_id) return
      const self = voiceSelf(get())
      if (self !== null && (voiceUsers[voice.channelId] ?? []).includes(self)) return
      joins.refused()
      endVoiceMedia()
    },
  } satisfies Handlers

  return {
    bindMedia,
    handlers,
    actions,
    applyMic,
    followVoiceRights,
    endRtc,
    resetCallEvents,
    recoverCallHistory,
    endVoiceMedia,
    joins,
  }
}
