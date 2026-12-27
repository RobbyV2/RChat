import { callBlock } from '../policy'
import { openActionMenu } from '../actions/menu'
import type { AccountSession } from '../client/session'
import { guestLabel, voiceSelf } from '../guest_voice'
import { guestStageOff, stageRestriction } from '../hosted_stage'
import { guestIdOf } from '../p2p/voice_guests'
import type { P2pApp } from '../p2p/app/runtime'
import { peerVoiceFull } from '../p2p/roles'
import type { MemberView } from '../p2p/server'
import { hostedVoiceFull, userRefFor } from '../selectors'
import type { Channel } from '../types'
import { shownMedia } from '../timeouts'
import { channelTarget } from '../viewing'
import { voiceStatus, type VoiceStatus } from '../voice_status'
import { VOICE_CHANNEL_FULL } from '../voice_capacity'
import { defineFeature, notInDms } from './feature'
import { hostedSwitches, offHere, roomSwitches } from './features'
import { built, type Live } from './live'

// Someone in a voice channel as its row in the channel list shows them.
export interface VoiceSeat {
  key: string
  self: boolean
  // An account shows as its server shows it; a key shows the picture and name its room has.
  face:
    | { kind: 'account'; username: string; server: string }
    | { kind: 'key'; ik: string; name: string; of: readonly MemberView[]; guest?: true }
  speaking: boolean
  status: VoiceStatus
  // Active camera and screen-share badges for media visible to this account.
  camera: boolean
  live: boolean
}

export interface VoiceChannelState {
  // You are in this channel.
  connected: boolean
  // Who is in it; nobody while the channel is closed by a viewing choice here.
  seats: VoiceSeat[]
  userLimit: number
  capacityBlocked: boolean
  // Why nobody can join it now: calls turned off here or on the site. Null while they are on.
  off: string | null
}

export interface Voice {
  channel: (key: string) => Live<VoiceChannelState>
  // Joins the channel, or shows it when you are in it already.
  enter: (key: string) => void
  // Leaves the place's voice channel you are in.
  leave: () => void
  // The menu of someone in a channel, where the place has one for them here.
  seatMenu: ((channel: string, seat: string, x: number, y: number) => void) | null
}

const perChannel = (make: (key: string) => Live<VoiceChannelState>) => {
  const made = new Map<string, Live<VoiceChannelState>>()
  return (key: string) => {
    let known = made.get(key)
    if (!known) {
      known = make(key)
      made.set(key, known)
    }
    return known
  }
}

const NOBODY: string[] = []

const maySeeRoster = (
  account: AccountSession,
  viewer: string | null,
  server: string,
  channel: Channel | undefined
) =>
  !!channel &&
  !!account.viewing.canView(channelTarget(viewer, 'instance', server, channel, account.conn))

// A hosted call takes precedence over the last voice room this device reported.
export const connectedPeerChannel = (
  room: string,
  voice: { room: string; ch: string } | null,
  hostedBusy: boolean
) => (!hostedBusy && voice?.room === room ? voice.ch : null)

// A channel closed by a viewing choice contributes neither names nor a count.
export const visibleVoiceUsers = (
  account: AccountSession,
  viewer: string | null,
  server: string,
  channel: Channel | undefined,
  users: string[] | undefined
) => (users?.length && maySeeRoster(account, viewer, server, channel) ? users : NOBODY)

const hosted = (account: AccountSession, server: string): Voice => {
  const { store, rtc, viewing } = account
  const subscribe = (changed: () => void) => {
    const stops = [store.subscribe(changed), viewing.useViewing.subscribe(changed)]
    return () => stops.forEach(stop => stop())
  }
  const channel = perChannel(key => {
    const id = Number(key)
    const state = (initial: boolean) =>
      built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          const stageClosed = guestStageOff(s, id)
          return [
            s.servers[server]?.channels,
            stageClosed ? undefined : s.voiceUsers[id],
            s.voice?.channelId === id,
            voiceSelf(s),
            s.me?.username ?? null,
            s.selfAudio,
            s.rtcTick,
            s.voiceMuted[id],
            s.voiceHushed[id],
            s.voiceAudio[id],
            viewing.useViewing.getState().revision,
            stageClosed ?? callBlock(s) ?? offHere(hostedSwitches(s, server), 'calls'),
            hostedVoiceFull(s, server, id),
            s.voiceStage[id],
          ] as const
        },
        ([
          channels,
          users,
          inRoom,
          mine,
          me,
          selfAudio,
          ,
          muted,
          hushedBy,
          audio,
          ,
          off,
          full,
          stage,
        ]) => {
          const c = channels?.find(x => x.id === id)
          const shown = maySeeRoster(account, me, server, c)
          const seats = (shown && users ? users : NOBODY).map((username): VoiceSeat => {
            const self = mine === username
            const restriction = stageRestriction(stage, username)
            const silenced = restriction !== null || !!muted?.includes(username)
            const hushed = !!hushedBy?.includes(username)
            const peer = inRoom && !self ? rtc.peer(username) : undefined
            const media = shownMedia(peer, silenced)
            // Outside the room, what they said about themselves in its roster.
            const said = inRoom || silenced ? null : (audio?.[username] ?? null)
            return {
              key: username,
              self,
              face: { kind: 'account', username, server },
              speaking: inRoom && rtc.isSpeaking(username) && !silenced && !hushed,
              status: voiceStatus({
                self: self && inRoom,
                selfAudio: restriction ? { ...selfAudio, muted: true } : selfAudio,
                live: restriction || peer ? { muted: !!restriction || !!peer?.muted } : null,
                roster: audio?.[username] ?? null,
                forced: hushed
                  ? 'staff'
                  : muted?.includes(username) || (!self && restriction === 'moderator')
                    ? 'timeout'
                    : null,
              }),
              camera: inRoom
                ? self
                  ? !silenced && rtc.videoTrack !== null
                  : media.cam
                : said?.camera === true,
              live: inRoom
                ? self
                  ? !silenced && rtc.sharing
                  : media.screen
                : said?.screen === true,
            }
          })
          return {
            connected: inRoom,
            seats,
            off,
            userLimit: shown ? (c?.user_limit ?? 0) : 0,
            capacityBlocked: shown && full,
          }
        }
      )
    return { get: state(false), initial: state(true), subscribe }
  })
  return {
    channel,
    enter: key => {
      const state = channel(key).get()
      if (state.capacityBlocked) return store.getState().setError(VOICE_CHANNEL_FULL)
      if (!state.connected && state.off !== null) return
      void store.getState().joinVoice(server, Number(key))
    },
    leave: () => store.getState().leaveVoice(),
    seatMenu: (_channel, seat, x, y) => {
      const user = userRefFor(store.getState(), seat)
      openActionMenu(x, y, { kind: 'member', user, server, where: 'list' }, undefined, account)
    },
  }
}

const peer = (app: P2pApp, room: string): Voice => {
  const { useP2p, callRtc, peerTarget, p2pServer, p2pVoice, owner } = app
  const subscribe = (changed: () => void) => {
    const stops = [
      useP2p.subscribe(changed),
      owner.store.subscribe(changed),
      owner.viewing.useViewing.subscribe(changed),
    ]
    return () => stops.forEach(stop => stop())
  }
  const connected = (key: string) => {
    const s = useP2p.getState()
    const a = owner.store.getState()
    return connectedPeerChannel(room, s.voice, !!(a.voice || a.call)) === key
  }
  const channel = perChannel(key => {
    const state = (initial: boolean) =>
      built(
        () => {
          const s = initial ? useP2p.getInitialState() : useP2p.getState()
          const a = initial ? owner.store.getInitialState() : owner.store.getState()
          const v = s.servers[room]
          const target = peerTarget(s, room, key)
          return [
            v?.voice[key],
            v?.members,
            connectedPeerChannel(room, s.voice, !!(a.voice || a.call)) === key,
            s.me,
            s.name,
            a.selfAudio,
            a.rtcTick,
            !!target && !owner.viewing.canView(target),
            owner.viewing.useViewing.getState().revision,
            offHere(roomSwitches(v, a.settings), 'calls'),
            v?.channels.find(c => c.id === key)?.userLimit ?? 0,
            peerVoiceFull(v, key, s.me),
          ] as const
        },
        ([users, members, inRoom, me, myName, selfAudio, , closed, , off, limit, full]) => {
          const seats = (closed ? [] : (users ?? [])).map((u): VoiceSeat => {
            const self = u.ik === me
            const other = inRoom && !self ? callRtc.peer(u.ik) : undefined
            const silenced = u.silenced === true
            const guest = guestIdOf(u.ik) !== null
            return {
              key: u.ik,
              self,
              face: {
                kind: 'key',
                ik: u.ik,
                name: guest
                  ? guestLabel(u.ik)
                  : (members?.find(m => m.ik === u.ik)?.name ?? (self ? myName : 'Member')),
                of: members ?? [],
                ...(guest ? { guest: true as const } : {}),
              },
              speaking: inRoom && callRtc.isSpeaking(u.ik),
              status: voiceStatus({
                self: self && inRoom,
                selfAudio: silenced ? { ...selfAudio, muted: true } : selfAudio,
                live: other ? { muted: other.muted || silenced } : null,
                roster: { muted: u.muted || silenced, deafened: u.deafened },
                forced: u.hushed ? 'staff' : null,
              }),
              camera:
                !u.unseen &&
                (inRoom
                  ? self
                    ? callRtc.videoTrack !== null
                    : !!other?.camOn
                  : u.camera === true),
              live:
                !u.unseen &&
                (inRoom ? (self ? callRtc.sharing : !!other?.screenOn) : u.screen === true),
            }
          })
          return {
            connected: inRoom,
            seats,
            off,
            userLimit: closed ? 0 : limit,
            capacityBlocked: !inRoom && !closed && full,
          }
        }
      )
    return { get: state(false), initial: state(true), subscribe }
  })
  return {
    channel,
    enter: key => {
      if (connected(key)) void p2pServer.openChannel(key)
      else {
        const state = channel(key).get()
        if (state.capacityBlocked) return owner.store.getState().setError(VOICE_CHANNEL_FULL)
        if (state.off === null) void p2pVoice.join(room, key)
      }
    },
    leave: () => p2pVoice.leave(),
    seatMenu: (_channel, seat, x, y) => {
      const v = useP2p.getState().servers[room]
      if (v && guestIdOf(seat) !== null) {
        const header = { header: guestLabel(seat) }
        return openActionMenu(x, y, { kind: 'p2p_voice_guest', v, name: seat }, header, owner, app)
      }
      const m = v?.members.find(x => x.ik === seat)
      if (v && m) openActionMenu(x, y, { kind: 'p2p_member', v, m }, undefined, owner, app)
    },
  }
}

// The voice channels of a server or a room as their rows in the channel list show them.
export const voice = defineFeature<Voice>('voice', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
