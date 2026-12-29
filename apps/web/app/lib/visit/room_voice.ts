import { create } from 'zustand'
import type { RoomVoiceUser, WsEvent } from '../api/gen'
import { GuestMicSounds } from '../call_sounds'
import type { AccountSession } from '../client/session'
import { audibleStreams } from '../guest_voice'
import type { MicSource } from '../mic'
import { micGate } from '../mic_gate'
import { PLAIN_SHARE } from '../screen'
import type { RoomVoiceMsg, RtcPayload } from '../realtime_types'
import { JoinAborted, RtcManager } from '../rtc'

// A guest's seat in a voice channel of a published P2P server, over its instance's socket (the
// app's or a frame's). The instance seats it through the server's bridge and passes the
// negotiation on; the media runs between the guest and each one there. Guests send audio only.

export type RoomVoiceEvent = Extract<WsEvent, { type: 'room_voice' | 'room_rtc' }>

export const VOICE_LOST = 'Voice disconnected.'

export interface RoomVoiceView {
  // The channel the guest is in or joining.
  at: { publication: string; ch: string } | null
  joining: boolean
  inVoice: boolean
  users: RoomVoiceUser[]
  // The server's moderators muted the guest for everyone.
  hushed: boolean
  muted: boolean
  error: string | null
  // Changes with the media, for what shows it.
  tick: number
}

const IDLE: RoomVoiceView = {
  at: null,
  joining: false,
  inVoice: false,
  users: [],
  hushed: false,
  muted: false,
  error: null,
  tick: 0,
}

export interface RoomVoiceDeps {
  account?: AccountSession
  mic: Required<MicSource>
  send: (msg: RoomVoiceMsg) => boolean
  // The guest's name in voice, once the socket gave one.
  name: () => string | null
  // The instance's ICE configuration.
  ice: () => Promise<RTCConfiguration>
}

export class RoomVoiceSeat {
  readonly view = create<RoomVoiceView>(() => IDLE)
  readonly rtc: RtcManager
  private sounds = new GuestMicSounds()
  private config: RTCConfiguration = { iceServers: [] }

  constructor(private deps: RoomVoiceDeps) {
    this.rtc = new RtcManager({
      signaler: {
        send: (to, _target, payload) => void deps.send({ type: 'room_rtc', to, payload }),
      },
      ice: () => this.config,
      gate: micGate,
      mic: deps.mic,
      screen: PLAIN_SHARE,
      mediaFor: () => ({ cameraAllowed: false, screenAllowed: false }),
    })
    this.rtc.onChange = () => this.view.setState(s => ({ tick: s.tick + 1 }))
    this.rtc.heardMuted = user => this.view.getState().users.some(u => u.id === user && u.muted)
  }

  get devices() {
    return this.deps.mic.devices()
  }

  async join(publication: string, ch: string) {
    const was = this.view.getState()
    if (was.at?.publication === publication && was.at.ch === ch && (was.joining || was.inVoice))
      return
    const name = this.deps.name()
    if (!name) return this.view.setState({ ...IDLE, error: VOICE_LOST })
    if (was.at) this.leave()
    const at = { publication, ch }
    this.view.setState({ ...IDLE, at, joining: true })
    try {
      const config = await this.deps.ice()
      if (this.view.getState().at !== at) return
      this.config = config
      await this.rtc.join(name, { p2pRoom: publication, ch }, false)
      if (this.view.getState().at !== at) return
      if (!this.deps.send({ type: 'room_voice_join', publication, channel: ch }))
        throw new Error(VOICE_LOST)
    } catch (e) {
      if (e instanceof JoinAborted || this.view.getState().at !== at) return
      this.release(e instanceof Error ? e.message : VOICE_LOST)
    }
  }

  leave() {
    if (!this.view.getState().at) return
    this.deps.send({ type: 'room_voice_leave' })
    this.release(null)
  }

  toggleMute() {
    const v = this.view.getState()
    if (!v.inVoice || v.hushed) return
    this.rtc.setMuted(!v.muted)
    this.view.setState({ muted: !v.muted })
    this.sounds.change(this.devices, !v.muted, this.deps.account)
  }

  // The socket closed: the seat went with it.
  lost() {
    if (this.view.getState().at) this.release(VOICE_LOST)
  }

  heard(ev: RoomVoiceEvent) {
    const at = this.view.getState().at
    if (!at || ev.publication !== at.publication || ev.channel !== at.ch) return
    if (ev.type === 'room_rtc') {
      void this.rtc.onSignal(ev.from, ev.payload as RtcPayload, {
        p2pRoom: at.publication,
        ch: at.ch,
      })
      return
    }
    if (ev.ended != null) return this.release(ev.ended)
    const me = this.deps.name()
    const v = this.view.getState()
    const inVoice = v.inVoice || ev.users.some(u => u.id === me)
    this.view.setState({ users: ev.users, hushed: ev.hushed, inVoice, joining: !inVoice })
    if (this.rtc.active() && this.rtc.muted !== (v.muted || ev.hushed))
      this.rtc.setMuted(v.muted || ev.hushed)
    if (inVoice) this.rtc.sync(ev.users.map(u => u.id))
  }

  // What to play: everyone's audio but the silenced ones'.
  audible() {
    const silenced = this.view
      .getState()
      .users.filter(u => u.silenced)
      .map(u => u.id)
    return audibleStreams(this.rtc.remoteStreams(), silenced, false)
  }

  private release(error: string | null) {
    this.sounds.close()
    this.rtc.leave()
    this.view.setState({ ...IDLE, error })
  }

  dispose() {
    this.sounds.close()
    this.rtc.dispose()
  }
}
