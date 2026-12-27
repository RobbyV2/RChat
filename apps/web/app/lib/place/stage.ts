import { createStore, type StoreApi } from 'zustand/vanilla'
import { CAN_ALL, canOf, p2pMask } from '../channel_perms'
import { accountPrompt } from '../features'
import { guestVoiceOff, voiceSelf } from '../guest_voice'
import { guestStageOff, stageRestriction } from '../hosted_stage'
import { handleName, personName, type NameValue } from '../names'
import type { P2pManager } from '../p2p'
import { displayName } from '../p2p/contacts'
import type { P2pApp } from '../p2p/app/runtime'
import { peerVoiceFull } from '../p2p/roles'
import type { VoiceUser } from '../p2p/voice'
import { asAccount } from '../people'
import type { RtcManager } from '../rtc'
import type { Quality } from '../sfu/client'
import type { WatchControl } from '../media_watch'
import { channelCan, hostedVoiceFull, voiceHushedIn, voiceMutedIn } from '../selectors'
import type { RChatState } from '../store_types'
import type { SelfAudio } from '../voice_layout'
import type { VoiceStageAction } from '../realtime_types'
import type { Channel, UserRef } from '../types'
import type { SeatAudio } from '../voice_status'
import { VOICE_CHANNEL_FULL } from '../voice_capacity'
import { defineFeature } from './feature'
import { looksAt } from './looks'
import { built, type Live } from './live'
import type { HostedDm, HostedServer, P2pDm, P2pRoom } from './place'

// How one seat's media stands: what to draw and whether they speak.
export interface SeatMedia {
  stream: MediaStream | null
  hasVideo: boolean
  watch?: WatchControl | null
  speaking: boolean
  ownCamera: boolean
  // What their own connection says of their mic, where it says anything.
  live: { muted: boolean } | null
}

export interface ShareMedia {
  stream: MediaStream | null
  id: string | null
  watch?: WatchControl | null
  // A still picture of the share, for a reader who is not watching it.
  picture?: string | null
}

// The line above a one-to-one call's stage.
export type StageHead =
  | { kind: 'contact'; active: boolean; name: string; video: boolean; since: number | null }
  | {
      kind: 'dm'
      active: boolean
      name: NameValue
      video: boolean
      // When it started (seconds), and whether it runs device to device.
      since: number | null
      direct: boolean
    }

export type StageJoin =
  { kind: 'none' } | { kind: 'join'; can: boolean } | { kind: 'shut'; line: string }

export interface StageState {
  // The reader is in it.
  joined: boolean
  // The reader's own seat key.
  self: string | undefined
  // Who is on the stage, and someone it waits for (a call ringing).
  users: readonly string[]
  pending: string | null
  // Seats are P2P identities (no instance profile to open).
  local: boolean
  // The hosted server whose looks the seats take.
  server: string | null
  head: StageHead | null
  topic: Channel | null
  // A P2P voice channel's roster, for its mesh notice.
  mesh: readonly VoiceUser[] | null
  // What the empty stage says, and the control under it.
  empty: string
  join: StageJoin
  // The stage drops its backdrop (a channel, or a call the reader is in).
  clear: boolean
  selfAudio: SelfAudio
  // Whose audio and video nobody plays: listed by the place, and timeouts by when they end.
  silenced: readonly string[]
  timeouts: readonly { who: string; until: number }[]
  hushed: readonly string[]
  // Whose video this device holds back until they are seen.
  unseen: readonly string[]
  // What the seats said about their own mic and sound.
  roster: (who: string) => SeatAudio | null
  // Hosted rooms expose the shared stage controls when the server supports them. Older
  // transports leave these undefined and continue to render an open room.
  mode?: 'open' | 'stage'
  live?: boolean
  speakers?: readonly string[]
  hands?: readonly string[]
  hostedSpotlight?: readonly string[]
  peerStage?: import('../p2p/stage_floor').StageView
}

interface StageMedia {
  state: Live<StageState>
  user: (who: string) => UserRef
  // The reader's own seat while joined; `quiet`: nobody plays their audio.
  own: (quiet: boolean) => SeatMedia
  seat: (who: string, quiet: boolean, hidden: boolean) => SeatMedia
  share: (who: string, self: boolean, hidden: boolean) => ShareMedia
  // The cameras the stage `view` draws while the reader is in it, each at most at a quality
  // (null: it draws none). A call through the media server gets only those.
  show: (view: symbol, cameras: ReadonlyMap<string, Quality> | null) => void
  join: () => void
  stageAction?: (action: VoiceStageAction) => void
}

interface SharePreview {
  who: string
  capture: string
}

export interface Stage extends StageMedia {
  preview: StoreApi<SharePreview | null>
}

export interface Stages {
  // The stage of channel `channel` of a server or a room; a DM's stage takes null.
  at: (channel: string | null) => Stage
}

const NONE: readonly string[] = []
const NO_TIMEOUTS: readonly { who: string; until: number }[] = []
const JOIN_LINE = 'Join to start talking.'

const keep = () => {
  let held: readonly string[] = NONE
  return (next: readonly string[]) => {
    if (held.length !== next.length || held.some((x, i) => x !== next[i]))
      held = next.length ? next : NONE
    return held
  }
}

const perChannel = (make: (channel: string | null) => StageMedia): Stages => {
  const made = new Map<string | null, Stage>()
  return {
    at: channel => {
      let known = made.get(channel)
      if (!known) {
        known = { ...make(channel), preview: createStore<SharePreview | null>(() => null) }
        made.set(channel, known)
      }
      return known
    },
  }
}

// What an rtc manager has of a seat.
const rtcSeat = (
  mgr: RtcManager,
  joined: boolean,
  who: string,
  quiet: boolean,
  hidden: boolean
) => {
  const peer = joined ? mgr.peer(who) : undefined
  const watch = peer?.camOn && !hidden ? mgr.watchControl(who, 'camera') : null
  return {
    stream: peer?.stream ?? null,
    hasVideo: watch?.watching ?? false,
    watch,
    speaking: joined && mgr.isSpeaking(who) && !quiet,
    ownCamera: false,
    live: peer ? { muted: peer.muted } : null,
  }
}

const rtcOwn = (mgr: RtcManager, self: string, quiet: boolean): SeatMedia => ({
  stream: mgr.local,
  hasVideo: mgr.videoTrack !== null,
  speaking: mgr.isSpeaking(self) && !quiet,
  ownCamera: mgr.videoTrack !== null,
  live: null,
})

const rtcShare = (mgr: RtcManager, who: string, self: boolean, hidden: boolean): ShareMedia => {
  if (self) return { stream: mgr.screenStream, id: mgr.shareId }
  const peer = mgr.peer(who)
  const shown = !hidden && (peer?.screenOn ?? false)
  const watch = shown ? mgr.watchControl(who, 'screen') : null
  return {
    stream: watch?.watching ? (peer?.screen ?? null) : null,
    id: shown ? (peer?.shareId ?? null) : null,
    watch,
    picture: watch && !watch.watching ? (peer?.picture ?? null) : null,
  }
}

const p2pOwn = (p2p: P2pManager): SeatMedia => ({
  stream: p2p.camView,
  hasVideo: p2p.camOn,
  speaking: p2p.localSpeaking,
  ownCamera: p2p.camOn,
  live: null,
})

const hostedVoice = (place: HostedServer, channel: string | null): StageMedia => {
  const { account, server } = place
  const { store, rtc } = account
  const people = looksAt(place)
  const id = channel === null ? null : Number(channel)
  const muted = keep()
  const hushed = keep()
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          id === null ? undefined : s.voiceUsers[id],
          id === null ? undefined : s.voiceAudio[id],
          s.voice,
          s.rtcTick,
          s.selfAudio,
          s.voiceMuted,
          s.voiceHushed,
          id === null ? undefined : s.voiceStage[id],
          s.me,
          s.guest,
          s.servers[server],
          s.settings,
          s.members[server],
          s.memberInfo[server],
          s.instance,
        ] as const
      },
      ([users, audio, voice, , selfAudio, , , stage]): StageState => {
        const s = initial ? store.getInitialState() : store.getState()
        const mine = voiceSelf(s)
        const stageClosed = guestStageOff(s, id)
        const guestOff = stageClosed ?? guestVoiceOff(s, server)
        const listed = muted(voiceMutedIn(s, id))
        const forced = stage
          ? (users ?? NONE).filter(user => stageRestriction(stage, user) !== null)
          : NONE
        const can = id === null ? CAN_ALL : channelCan(s, server, id)
        const shut =
          guestOff ??
          (id !== null && can.connect && hostedVoiceFull(s, server, id) ? VOICE_CHANNEL_FULL : null)
        return {
          joined: id !== null && voice?.channelId === id,
          self: mine ?? undefined,
          users: stageClosed ? NONE : (users ?? NONE),
          pending: null,
          local: false,
          server,
          head: null,
          topic: s.servers[server]?.channels.find(c => c.id === id) ?? null,
          mesh: null,
          empty:
            mine === null
              ? `${accountPrompt(s.settings)} to join voice.`
              : shut !== null
                ? `${shut}.`
                : JOIN_LINE,
          join:
            mine === null
              ? { kind: 'none' }
              : shut !== null
                ? { kind: 'shut', line: shut }
                : { kind: 'join', can: can.connect },
          clear: true,
          selfAudio,
          silenced: listed.length || forced.length ? [...new Set([...listed, ...forced])] : NONE,
          timeouts: NO_TIMEOUTS,
          hushed: hushed(voiceHushedIn(s, id)),
          unseen: NONE,
          roster: who => audio?.[who] ?? null,
          mode: stage?.mode === 'stage' ? 'stage' : 'open',
          live: stage?.live ?? false,
          speakers: stage?.speakers ?? NONE,
          hands: stage?.hands ?? NONE,
          hostedSpotlight: stage?.live ? stage.spotlight : NONE,
        }
      }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    user: who => people.person(who),
    own: quiet => rtcOwn(rtc, voiceSelf(store.getState()) ?? '', quiet),
    seat: (who, quiet, hidden) =>
      rtcSeat(rtc, id !== null && store.getState().voice?.channelId === id, who, quiet, hidden),
    share: (who, self, hidden) => rtcShare(rtc, who, self, hidden),
    show: (view, cameras) => rtc.show(view, cameras),
    join: () => {
      if (id !== null) void store.getState().joinVoice(server, id)
    },
    stageAction: action => {
      if (id !== null) store.getState().stageAction(id, action)
    },
  }
}

const hostedCall = (place: HostedDm): StageMedia => {
  const { account, dmId } = place
  const { store, rtc, files: p2p } = account
  const people = looksAt(place)
  const callOf = (s: RChatState) => (s.call?.dmId === dmId ? s.call : null)
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          callOf(s),
          s.voice,
          s.rtcTick,
          s.selfAudio,
          s.me,
          s.dms,
          s.guest,
          s.settings,
        ] as const
      },
      ([call, voice, , selfAudio, me]): StageState => {
        const s = initial ? store.getInitialState() : store.getState()
        const mine = voiceSelf(s)
        const direct = call?.kind === 'p2p'
        const joined = !!call && !voice && (direct ? p2p.mediaActive() : rtc.active())
        const pending =
          call?.state === 'ringing' ? (call.dmUsers.find(u => u !== me?.username) ?? null) : null
        const dm = s.dms.find(d => d.id === dmId)
        return {
          joined,
          self: mine ?? undefined,
          users: call
            ? call.state === 'active'
              ? call.dmUsers
              : call.dmUsers.filter(u => u === me?.username)
            : NONE,
          pending,
          local: false,
          server: null,
          head: call
            ? {
                kind: 'dm',
                active: call.state === 'active',
                name: dm ? personName(asAccount(dm.other, 'call')) : handleName(pending ?? ''),
                video: call.video,
                since: call.since,
                direct,
              }
            : null,
          topic: null,
          mesh: null,
          empty: mine === null ? `${accountPrompt(s.settings)} to join voice.` : JOIN_LINE,
          join: { kind: 'none' },
          clear: joined,
          selfAudio,
          silenced: NONE,
          timeouts: NO_TIMEOUTS,
          hushed: NONE,
          unseen: NONE,
          roster: () => null,
        }
      }
    )
  const direct = () => callOf(store.getState())?.kind === 'p2p'
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    user: who => people.person(who),
    own: quiet => (direct() ? p2pOwn(p2p) : rtcOwn(rtc, voiceSelf(store.getState()) ?? '', quiet)),
    seat: (who, quiet, hidden) => {
      const joined = state(false)().joined
      if (!direct()) return rtcSeat(rtc, joined, who, quiet, hidden)
      const watch = joined && !hidden && p2p.remoteCamOn ? p2p.watchControl('camera') : null
      return {
        stream: joined ? p2p.remote : null,
        hasVideo: watch?.watching ?? false,
        watch,
        speaking: joined && p2p.remoteSpeaking,
        ownCamera: false,
        live: joined ? { muted: p2p.remoteMuted } : null,
      }
    },
    share: (who, self, hidden) => {
      if (!direct()) return rtcShare(rtc, who, self, hidden)
      if (self) return { stream: p2p.screenView, id: p2p.shareId }
      const watch = !hidden && p2p.remoteScreenOn ? p2p.watchControl('screen') : null
      return {
        stream: watch?.watching ? p2p.remoteScreen : null,
        id: watch ? p2p.remoteShareId : null,
        watch,
        picture: watch && !watch.watching ? p2p.remotePicture : null,
      }
    },
    show: (view, cameras) => rtc.show(view, cameras),
    join: () => {},
  }
}

type PeerState = ReturnType<P2pApp['useP2p']['getState']>

const roomVoice = (place: P2pRoom, channel: string | null): StageMedia => {
  const { app, account, room } = place
  const { useP2p } = app
  const { store } = account
  const people = looksAt(place)
  const unseen = keep()
  const unheard = keep()
  const ch = channel ?? ''
  const state = (initial: boolean) =>
    built(
      () => {
        const p = initial ? useP2p.getInitialState() : useP2p.getState()
        const s = initial ? store.getInitialState() : store.getState()
        return [
          p.servers[room],
          p.voice,
          p.me,
          p.reader || p.elsewhere,
          s.voice,
          s.call,
          s.rtcTick,
          s.selfAudio,
        ] as const
      },
      ([v, mine, me, elsewhere, voice, call, , selfAudio]): StageState => {
        const users = v?.voice[ch] ?? []
        const peerStage =
          !elsewhere && v?.me === 'join' && !v.readOnly && !v.awaitingAcl
            ? v.stages?.[ch]
            : undefined
        const keptOut = me && peerStage?.keptOut.includes(me)
        const mask = v ? p2pMask(v, ch) : null
        const can = mask === null ? CAN_ALL : canOf(mask)
        const full = can.connect && peerVoiceFull(v, ch, me)
        const timeouts = (v?.members ?? []).flatMap(m =>
          m.timeoutUntil === undefined ? [] : [{ who: m.ik, until: m.timeoutUntil }]
        )
        return {
          joined: !voice && !call && mine?.room === room && mine.ch === ch && app.callRtc.active(),
          self: me ?? '',
          users: users.map(u => u.ik),
          pending: null,
          local: true,
          server: null,
          head: null,
          topic: null,
          mesh: users,
          empty: elsewhere ? 'P2P is open in another tab.' : JOIN_LINE,
          join: elsewhere
            ? { kind: 'none' }
            : keptOut
              ? { kind: 'shut', line: "You can't join this room right now." }
              : full
                ? { kind: 'shut', line: VOICE_CHANNEL_FULL }
                : { kind: 'join', can: can.connect },
          clear: true,
          selfAudio,
          peerStage,
          mode: peerStage?.sid ? 'stage' : 'open',
          live: peerStage?.status === 'live' && peerStage.on,
          speakers: peerStage?.speakers ?? NONE,
          hands: peerStage?.hands ?? NONE,
          silenced: unheard(
            users
              .filter(u => u.silenced && (u.unseen || !peerStage?.muted.includes(u.ik)))
              .map(u => u.ik)
          ),
          timeouts: timeouts.length ? timeouts : NO_TIMEOUTS,
          hushed: peerStage?.muted ?? NONE,
          unseen: unseen(users.filter(u => u.unseen).map(u => u.ik)),
          roster: who => users.find(u => u.ik === who) ?? null,
        }
      }
    )
  const get = state(false)
  return {
    state: {
      get,
      initial: state(true),
      subscribe: changed => {
        const stops = [useP2p.subscribe(changed), store.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    user: who => {
      const p: PeerState = useP2p.getState()
      const user = people.person(who)
      return who === p.me ? { ...user, display_name: p.name || 'You' } : user
    },
    own: quiet => rtcOwn(app.callRtc, useP2p.getState().me ?? '', quiet),
    seat: (who, quiet, hidden) => rtcSeat(app.callRtc, get().joined, who, quiet, hidden),
    share: (who, self, hidden) => rtcShare(app.callRtc, who, self, hidden),
    show: (view, cameras) => app.callRtc.show(view, cameras),
    join: () => void app.p2pVoice.join(room, ch),
    stageAction: action => {
      const state = get()
      if (state.joined && state.self && state.peerStage)
        void app.p2pVoice.stageAction(room, ch, state.self, state.peerStage.sid, action)
    },
  }
}

const contactCall = (place: P2pDm): StageMedia => {
  const { app, account, room } = place
  const { useP2p } = app
  const { store } = account
  const nameOf = (p: PeerState, ik: string) => {
    const c = p.contacts.find(x => x.ik === ik)
    return c ? displayName(c) : 'Contact'
  }
  const state = (initial: boolean) =>
    built(
      () => {
        const p = initial ? useP2p.getInitialState() : useP2p.getState()
        const s = initial ? store.getInitialState() : store.getState()
        return [p.call, p.me, p.contacts, s.voice, s.call, s.rtcTick, s.selfAudio] as const
      },
      ([c, me, , voice, hosted, , selfAudio]): StageState => {
        const p = initial ? useP2p.getInitialState() : useP2p.getState()
        const call = c?.room === room && !voice && !hosted ? c : null
        const self = me ?? ''
        const joined =
          !!call && app.callRtc.active() && (call.dir === 'out' || call.state === 'active')
        return {
          joined,
          self,
          users: call
            ? call.state === 'active'
              ? [self, call.peer]
              : call.dir === 'out'
                ? [self]
                : NONE
            : NONE,
          pending: call?.state === 'ringing' && call.dir === 'out' ? call.peer : null,
          local: true,
          server: null,
          head: call
            ? {
                kind: 'contact',
                active: call.state === 'active',
                name: nameOf(p, call.peer),
                video: call.video,
                since: call.since === null ? null : Math.floor(call.since / 1000),
              }
            : null,
          topic: null,
          mesh: null,
          empty: JOIN_LINE,
          join: { kind: 'none' },
          clear: joined,
          selfAudio,
          silenced: NONE,
          timeouts: NO_TIMEOUTS,
          hushed: NONE,
          unseen: NONE,
          roster: () => null,
        }
      }
    )
  const get = state(false)
  return {
    state: {
      get,
      initial: state(true),
      subscribe: changed => {
        const stops = [useP2p.subscribe(changed), store.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    user: who => {
      const p = useP2p.getState()
      return app.p2pUser(who, who === p.me ? p.name || 'You' : nameOf(p, who))
    },
    own: quiet => rtcOwn(app.callRtc, useP2p.getState().me ?? '', quiet),
    seat: (who, quiet, hidden) => rtcSeat(app.callRtc, get().joined, who, quiet, hidden),
    share: (who, self, hidden) => rtcShare(app.callRtc, who, self, hidden),
    show: (view, cameras) => app.callRtc.show(view, cameras),
    join: () => {},
  }
}

// The stage of a place's voice channel or call: who sits there, their media, and joining.
export const stage = defineFeature<Stages>('stage', {
  hostedServer: place => perChannel(channel => hostedVoice(place, channel)),
  p2pRoom: place => perChannel(channel => roomVoice(place, channel)),
  hostedDm: place => perChannel(() => hostedCall(place)),
  p2pDm: place => perChannel(() => contactCall(place)),
})
