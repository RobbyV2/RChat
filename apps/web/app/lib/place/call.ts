import { CAN_ALL, canOf, p2pMask, type ChannelCan } from '../channel_perms'
import type { AccountSession } from '../client/session'
import { voiceSelf } from '../guest_voice'
import type { P2pApp } from '../p2p/app/runtime'
import type { LinkQuality } from '../voice_layout'
import { channelCan, myTimeoutEnds, voiceHushedIn, voiceMutedIn } from '../selectors'
import { defineFeature } from './feature'
import { hostedSwitches, roomSwitches } from './features'
import { callMediaChoices } from '../features/switches'
import type { MediaSelection } from '../negotiation'
import { built, type Live } from './live'
import type { HostedDm, HostedServer, P2pDm, P2pRoom } from './place'

// The call or voice channel a place holds, as its stage and dock draw it.
export interface CallState extends MediaSelection {
  // The place holds the media now.
  live: boolean
  // A voice channel (else a one-to-one call).
  channel: boolean
  connected: boolean
  quality: LinkQuality
  // Audio goes through the instance's media server.
  relay: boolean
  camera: boolean
  sharing: boolean
  // The share carries the audio of what is shared.
  sharingAudio: boolean
  // A screen share's audio did not come along: the share says so.
  audioNote: boolean
  // The reader's own switches.
  muted: boolean
  deafened: boolean
  // The reader is muted by the place: by its listing of them, or a timeout that ends at
  // `timeoutEnds` (ms; null without one).
  listed: boolean
  timeoutEnds: number | null
  // Staff muted the reader for everyone, as a guest.
  hushed: boolean
  // What the reader holds where they are (everything in a call).
  can: ChannelCan
  // Whose audio nobody plays here: listed by the place, and members whose timeout runs (by key,
  // with when it ends).
  silenced: readonly string[]
  timeouts: readonly { who: string; until: number }[]
  // Whose audio staff hushed.
  hushedOthers: readonly string[]
}

export interface Call {
  state: Live<CallState>
  // The streams the other side sends, by who sends them.
  streams: () => [string, MediaStream][]
  leave: () => void
  toggleMute: () => void
  toggleDeafen: () => void
  toggleCamera: () => Promise<void>
  toggleShare: () => Promise<void>
  // Asks for something else to share in place of the running share.
  changeShare: () => Promise<void>
  // The stats of every connection the call holds now, by whose it is ('' for the media
  // server's).
  stats: () => Promise<[string, Iterable<unknown>][]>
}

const NONE: readonly string[] = []
const NO_TIMEOUTS: readonly { who: string; until: number }[] = []

const idle = (channel: boolean): CallState => ({
  live: false,
  channel,
  connected: false,
  quality: 'connecting',
  relay: false,
  camera: false,
  sharing: false,
  cameraAllowed: false,
  screenAllowed: false,
  sharingAudio: false,
  audioNote: false,
  muted: false,
  deafened: false,
  listed: false,
  timeoutEnds: null,
  hushed: false,
  can: CAN_ALL,
  silenced: NONE,
  timeouts: NO_TIMEOUTS,
  hushedOthers: NONE,
})

const same = (a: readonly string[], b: readonly string[]) =>
  a.length === b.length && a.every((x, i) => x === b[i])

// Keeps a list's identity while its contents stay the same.
const keep = () => {
  let held: readonly string[] = NONE
  return (next: readonly string[]) => {
    if (!same(held, next)) held = next.length ? next : NONE
    return held
  }
}

const accountActions = (account: AccountSession) => ({
  toggleMute: () => account.store.getState().toggleMute(),
  toggleDeafen: () => account.store.getState().toggleDeafen(),
  toggleCamera: () => account.store.getState().toggleCamera(),
  toggleShare: () => account.store.getState().toggleShare(),
  changeShare: () => account.store.getState().changeShare(),
})

const hostedVoice = ({ account, server }: HostedServer): Call => {
  const { store, rtc } = account
  const muted = keep()
  const hushed = keep()
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        const voice = s.voice?.server === server ? s.voice : null
        return [
          voice,
          s.rtcTick,
          s.selfAudio,
          s.voiceMuted,
          s.voiceHushed,
          s.me,
          s.servers[server],
          s.settings,
        ] as const
      },
      ([voice]): CallState => {
        const s = initial ? store.getInitialState() : store.getState()
        if (!voice) return idle(true)
        const listed = muted(voiceMutedIn(s, voice.channelId))
        const self = voiceSelf(s)
        const staff = hushed(voiceHushedIn(s, voice.channelId))
        return {
          live: true,
          channel: true,
          connected: rtc.active(),
          ...callMediaChoices(hostedSwitches(s, server, voice.channelId)),
          quality: rtc.quality(),
          relay: rtc.transport() !== 'mesh',
          camera: rtc.videoTrack !== null,
          sharing: rtc.sharing,
          sharingAudio: rtc.sharingAudio,
          audioNote: rtc.audioNote,
          muted: s.selfAudio.muted,
          deafened: s.selfAudio.deafened,
          listed: !!s.me && listed.includes(s.me.username),
          timeoutEnds: myTimeoutEnds(s, server),
          hushed: self !== null && staff.includes(self),
          can: channelCan(s, server, voice.channelId),
          silenced: listed,
          timeouts: NO_TIMEOUTS,
          hushedOthers: staff,
        }
      }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    streams: () => rtc.remoteStreams(),
    leave: () => store.getState().leaveVoice(),
    stats: () => rtc.stats(),
    ...accountActions(account),
  }
}

const hostedCall = ({ account, dmId }: HostedDm): Call => {
  const { store, rtc, files: p2p } = account
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        const call = s.call?.dmId === dmId && !s.voice ? s.call : null
        return [call, s.rtcTick, s.selfAudio, s.settings] as const
      },
      ([call, , self]): CallState => {
        if (!call) return idle(false)
        const peer = call.kind === 'p2p'
        return {
          ...idle(false),
          ...callMediaChoices(
            hostedSwitches(initial ? store.getInitialState() : store.getState(), null)
          ),
          live: true,
          connected: peer ? p2p.mediaActive() : rtc.active(),
          quality: peer ? (p2p.remote ? 'good' : 'connecting') : rtc.quality(),
          relay: !peer && rtc.transport() !== 'mesh',
          camera: peer ? p2p.camOn : rtc.videoTrack !== null,
          sharing: peer ? p2p.shareOn : rtc.sharing,
          sharingAudio: peer ? p2p.sharingAudio : rtc.sharingAudio,
          audioNote: peer ? p2p.audioNote : rtc.audioNote,
          muted: self.muted,
          deafened: self.deafened,
        }
      }
    )
  // The other person of a direct call, as its streams and stats name them.
  const directPeer = () => {
    const { call, me, dms } = store.getState()
    return (
      dms.find(dm => dm.id === dmId)?.other.username ??
      (me && call?.dmUsers.find(user => user !== me.username)) ??
      `@dm-${dmId}`
    )
  }
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    streams: () => {
      const { call } = store.getState()
      if (call?.kind !== 'p2p') return rtc.remoteStreams()
      const peer = directPeer()
      return [
        ...(p2p.remote ? [[peer, p2p.remote] as [string, MediaStream]] : []),
        ...(p2p.remoteScreen && p2p.watchingScreen
          ? [[`${peer}:screen`, p2p.remoteScreen] as [string, MediaStream]]
          : []),
      ]
    },
    leave: () => store.getState().hangupCall(),
    stats: async () => {
      if (store.getState().call?.kind !== 'p2p') return rtc.stats()
      const report = await p2p.callStats()
      return report ? [[directPeer(), report]] : []
    },
    ...accountActions(account),
  }
}

// The P2P media of `app`, read the same way for a room's voice and a contact call.
const peerMedia = (app: P2pApp) => {
  const rtc = app.callRtc
  return {
    connected: rtc.active(),
    quality: rtc.quality() ?? 'connecting',
    relay: rtc.transport() !== 'mesh',
    camera: rtc.videoTrack !== null,
    sharing: rtc.sharing,
    sharingAudio: rtc.sharingAudio,
    audioNote: rtc.audioNote,
  }
}

const roomVoice = (place: P2pRoom): Call => {
  const { app, account, room } = place
  const { useP2p } = app
  const { store } = account
  const unheard = keep()
  const state = (initial: boolean) =>
    built(
      () => {
        const p = initial ? useP2p.getInitialState() : useP2p.getState()
        const s = initial ? store.getInitialState() : store.getState()
        const voice = p.voice?.room === room ? p.voice : null
        return [voice, p.servers[room], s.rtcTick, s.selfAudio, s.settings] as const
      },
      ([voice, v, , self, settings]): CallState => {
        if (!voice) return idle(true)
        const mask = v ? p2pMask(v, voice.ch) : null
        const stage = v?.stages?.[voice.ch]
        const me = useP2p.getState().me
        const listener = stage?.sid && me && !stage.speakers.includes(me)
        const can = mask === null ? CAN_ALL : canOf(mask)
        const timeouts = (v?.members ?? []).flatMap(m =>
          m.timeoutUntil === undefined ? [] : [{ who: m.ik, until: m.timeoutUntil }]
        )
        return {
          ...idle(true),
          ...callMediaChoices(roomSwitches(v, settings, voice.ch)),
          live: true,
          ...peerMedia(app),
          muted: self.muted,
          deafened: self.deafened,
          timeoutEnds: v?.timedOutUntil ?? null,
          can: listener ? { ...can, speak: false, video: false } : can,
          hushed: !!me && !!stage?.muted.includes(me),
          hushedOthers: stage?.muted ?? NONE,
          silenced: unheard((v?.voice[voice.ch] ?? []).filter(u => u.silenced).map(u => u.ik)),
          timeouts: timeouts.length ? timeouts : NO_TIMEOUTS,
        }
      }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const stops = [useP2p.subscribe(changed), store.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    streams: () => app.callRtc.remoteStreams(),
    leave: () => app.p2pVoice.leave(),
    stats: () => app.callRtc.stats(),
    ...accountActions(account),
  }
}

const contactCall = (place: P2pDm): Call => {
  const { app, account, room } = place
  const { useP2p } = app
  const { store } = account
  const state = (initial: boolean) =>
    built(
      () => {
        const p = initial ? useP2p.getInitialState() : useP2p.getState()
        const s = initial ? store.getInitialState() : store.getState()
        const call = p.call?.room === room ? p.call : null
        return [call, s.rtcTick, s.selfAudio, s.settings] as const
      },
      ([call, , self, settings]): CallState =>
        !call
          ? idle(false)
          : {
              ...idle(false),
              ...callMediaChoices(roomSwitches(null, settings)),
              live: true,
              ...peerMedia(app),
              muted: self.muted,
              deafened: self.deafened,
            }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const stops = [useP2p.subscribe(changed), store.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    streams: () => app.callRtc.remoteStreams(),
    leave: () => app.p2pCall.hangup(),
    stats: () => app.callRtc.stats(),
    ...accountActions(account),
  }
}

// The call or voice channel of a place: what its stage draws and what its controls do.
export const call = defineFeature<Call>('call', {
  hostedServer: hostedVoice,
  p2pRoom: roomVoice,
  hostedDm: hostedCall,
  p2pDm: contactCall,
})
