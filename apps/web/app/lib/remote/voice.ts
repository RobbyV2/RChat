import { decode, type VoiceStageState } from '../api/gen'
import { callControl } from '../call_sounds'
import type { CallClaim } from '../client/calls'
import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import type { Cancel } from '../clock'
import { isGuestName } from '../guest_voice'
import { stageRestriction } from '../hosted_stage'
import { limitsOf } from '../instance_limits'
import { micGate } from '../mic_gate'
import { cell } from '../place/live'
import { HostedServer } from '../place/place'
import { callBlock } from '../policy'
import { accountUsername, formatQualified, isHomeHost, parseQualified } from '../qualified'
import { hidesIp, isTurn } from '../relays'
import { RtcManager } from '../rtc'
import { readPayload } from '../rtc_payload'
import { shareSource, useShareSetup } from '../screen_share'
import type { RChatState } from '../store_types'
import { VOICE_USER_LIMIT_MAX } from '../voice_capacity'
import type { VoiceAct } from '../voice_keys'
import { SELF_AUDIO_IDLE, toggleDeafenAudio, toggleMicAudio } from '../voice_layout'
import { homeHost, joinDisabled, placeKey, serverHost, supportsRemote, type Place } from './servers'
import { HolderSfu, relaySignal } from './voice_sfu'

export { relaySignal }

export const ADDRESS_NOTICE =
  'People in this call can see your network address. Turn on relay only to hide it.'
const LOST = 'Voice disconnected. Join again to reconnect.'
const NO_RELAY = 'Relay only is on. A working TURN relay is needed to join voice.'
const acknowledged = new WeakMap<AbortSignal, Set<string>>()
const shortcuts = new WeakMap<CallClaim, VoiceAct>()

export const remoteCallAction = (claim: CallClaim) => shortcuts.get(claim)

export function voiceBlock(s: RChatState) {
  if (!supportsRemote(s)) return 'Sign in to join voice.'
  return joinDisabled(s) ?? callBlock(s)
}

function participant(id: string) {
  if (isGuestName(id)) return false
  const { name, host } = parseQualified(id)
  return accountUsername(name) === name && (host === null || serverHost(host) === host)
}

export interface VoiceStream {
  watch: (heard: (event: unknown) => void) => Cancel
  send: (msg: Record<string, unknown>) => void
}

export interface VoiceRights {
  speak: boolean
  video: boolean
  camera: boolean
  screen: boolean
}

const idle = {
  status: 'idle' as 'idle' | 'notice' | 'joining' | 'joined',
  error: null as string | null,
  users: [] as string[],
  stage: null as VoiceStageState | null,
  audio: { ...SELF_AUDIO_IDLE, muted: true },
  relay: false,
  choosing: false,
  tick: 0,
}

// This instance's channel numbers and unqualified names are local to the
// holder. No remote message goes through the account's local RTC manager.
export class RemoteVoiceSeat {
  readonly view = cell({ ...idle })
  readonly rtc: RtcManager
  readonly me: string
  private sfu: HolderSfu
  private config: RTCConfiguration = { iceServers: [], iceTransportPolicy: 'relay' }
  private stops: Cancel[] = []
  private sentJoin = false
  private generation = 0
  private expires: Cancel | null = null
  private rights: VoiceRights = { speak: false, video: false, camera: false, screen: false }
  private setup: (() => void) | null = null
  private capture = 0
  private forced = new Set<string>()
  private staff = new Set<string>()
  private rosterMute = new Set<string>()

  constructor(
    private account: AccountSession,
    private room: Place & { channel: number },
    private stream: VoiceStream
  ) {
    const s = account.store.getState()
    this.me = formatQualified(s.me?.username ?? '', homeHost(s) || account.conn.host)
    this.sfu = new HolderSfu(
      account,
      room,
      () => this.view.get().status === 'joined',
      () => this.config,
      msg => stream.send(msg),
      () => this.rtc.refreshTransport()
    )
    this.rtc = new RtcManager({
      signaler: {
        send: (to, target, payload) => {
          const { users, status, relay } = this.view.get()
          if (status !== 'joined' || target.channelId !== room.channel || !users.includes(to))
            return
          if (relay && !relaySignal(payload)) return
          this.send({ type: 'rtc_signal', to, channel_id: room.channel, dm_id: null, payload })
        },
      },
      ice: () => this.config,
      sfu: this.sfu,
      mic: account.mic,
      gate: micGate,
      screen: shareSource(() => limitsOf(account.store.getState().instance).screen_share),
      mediaFor: () => this.media(),
    })
    this.rtc.heardMuted = who => this.rosterMute.has(who)
  }

  // Receiving follows the feature switches. Publishing additionally needs
  // the holder's Video permission, including for a screen with no camera.
  private media() {
    const { settings } = this.account.store.getState()
    return {
      cameraAllowed: this.rights.camera && settings.video,
      screenAllowed: this.rights.screen && settings.screen_share,
    }
  }

  setRights(rights: VoiceRights) {
    this.rights = rights
    const media = this.media()
    this.rtc.setMediaChoices(media)
    if (!rights.video || !media.screenAllowed) this.stopShare()
    if (!rights.video || !media.cameraAllowed) void this.rtc.camera(false)
    this.applyModeration()
  }

  private send(msg: Record<string, unknown>) {
    try {
      this.stream.send(msg)
    } catch {
      this.leave(LOST)
    }
  }

  async join() {
    const { account, room } = this
    const { status } = this.view.get()
    if (status !== 'idle' && status !== 'notice') return
    const session = account.lifetime.sessionMark()
    const generation = ++this.generation
    const current = () => generation === this.generation && !session.aborted
    const s = account.store.getState()
    const home = homeHost(s) || account.conn.host
    const blocked = voiceBlock(s)
    if (
      blocked ||
      s.wsStatus !== 'green' ||
      !s.me ||
      !participant(this.me) ||
      this.me !== formatQualified(s.me.username, home) ||
      serverHost(room.host) !== room.host ||
      isHomeHost(room.host, home)
    )
      return this.leave(blocked ?? LOST)
    this.view.set({ ...idle, status: 'joining' })
    const stop = () => this.leave(LOST)
    session.addEventListener('abort', stop)
    this.stops.push(
      () => session.removeEventListener('abort', stop),
      account.store.subscribe((now, prev) => {
        if (voiceBlock(now) || now.wsStatus !== 'green' || now.me?.username !== s.me?.username)
          return stop()
        if (now.settings.sfu !== prev.settings.sfu) this.rtc.refreshTransport()
        if (
          now.settings.video !== prev.settings.video ||
          now.settings.screen_share !== prev.settings.screen_share
        )
          this.setRights(this.rights)
      })
    )
    try {
      const plan = await account.relays.check(account.relays.prefs.choice)
      if (!current()) return
      const relay = hidesIp(plan)
      if (
        (account.ice.relayWanted() && !relay) ||
        (relay && !plan.config.iceServers?.some(server => [server.urls].flat().some(isTurn)))
      )
        return this.leave(NO_RELAY)

      const hosts = acknowledged.get(session) ?? new Set<string>()
      if (!relay && !hosts.has(room.host)) {
        if (status !== 'notice') {
          this.leave()
          this.view.set({ ...idle, status: 'notice' })
          return
        }
        hosts.add(room.host)
        acknowledged.set(session, hosts)
      }

      this.config = plan.config
      this.view.set({ ...idle, relay, status: 'joining' })
      // Never fall back from a selected relay or keep a direct connection
      // when the user has changed the transport policy.
      this.stops.push(
        account.relays.onChange(stop),
        account.ice.onChange(() => {
          if ((!relay && account.ice.relayWanted()) || hidesIp(account.relays.resolve()) !== relay)
            stop()
        })
      )
      const source = {
        place: HostedServer.open(account, '\0remote' + placeKey(room)),
        sharingScreen: () => this.rtc.sharing,
        remoteVoice: { me: this.me, view: this.view },
      }
      const claim = await client.calls.request(source, () => this.leave(), current)
      if (!current()) return claim?.release()
      if (!claim?.current()) return this.leave()
      shortcuts.set(claim, action => {
        if (action === 'disconnect') this.leave()
        if (action === 'toggleMute') this.toggleMute()
        if (action === 'toggleDeafen') this.toggleDeafen()
        if (action === 'toggleCamera') void this.camera()
      })
      this.stops.push(() => {
        shortcuts.delete(claim)
        claim.release()
      })
      // Native "stop sharing" and a disconnected camera also change the
      // roster. Keep the audio state in sync without reacting to every VAD tick.
      let sharing = false
      let camera = false
      this.rtc.onChange = () => {
        this.view.set(s => ({ ...s, tick: s.tick + 1 }))
        const next = !!this.rtc.videoTrack
        if (sharing === this.rtc.sharing && camera === next) return
        camera = next
        sharing = this.rtc.sharing
        account.store.setState(s => ({ rtcTick: s.rtcTick + 1 }))
        this.audio()
      }
      await this.rtc.join(this.me, { channelId: room.channel }, true)
      if (!current()) return
      const unwatch = this.stream.watch(event => {
        if (current()) this.heard(event)
      })
      if (!current()) return unwatch()
      this.stops.push(
        unwatch,
        account.time.after(15_000, () => {
          if (this.view.get().status === 'joining') stop()
        })
      )
      this.sentJoin = true
      this.send({ type: 'voice_join', channel_id: room.channel, muted: true, deafened: false })
    } catch (e) {
      if (current()) this.leave(e instanceof Error ? e.message : LOST)
    }
  }

  leave(error: string | null = null) {
    ++this.generation
    this.cancelSetup()
    this.expires?.()
    this.expires = null
    const sent = this.sentJoin
    this.sentJoin = false
    const stops = this.stops.splice(0)
    this.view.set({ ...idle, error })
    this.rtc.leave()
    this.sfu.reset()
    this.forced.clear()
    this.staff.clear()
    this.rosterMute.clear()
    if (sent) {
      try {
        this.stream.send({ type: 'voice_leave' })
      } catch {
        // A lost stream also expires at the holder. Always release the mic.
      }
    }
    for (const stop of stops) stop()
  }

  // Media can outlive signalling. Each 30-second keepalive returns a fresh
  // roster. Close after two missed replies, even if the local socket is up.
  private renew() {
    this.expires?.()
    this.expires = this.account.time.after(75_000, () => this.leave(LOST))
  }

  silenced(who: string) {
    const { stage } = this.view.get()
    return (
      (who === this.me && !this.rights.speak) ||
      this.forced.has(who) ||
      this.staff.has(who) ||
      stageRestriction(stage ?? undefined, who) !== null
    )
  }

  audible() {
    const { audio, users } = this.view.get()
    // Keep the source separate from the name. A colon can be part of a
    // username or the port of its instance.
    const audible: { key: string; stream: MediaStream; muted: boolean }[] = []
    for (const user of users) {
      if (user === this.me || this.silenced(user)) continue
      const peer = this.rtc.peer(user)
      if (peer?.stream)
        audible.push({ key: 'mic:' + user, stream: peer.stream, muted: audio.deafened })
      if (
        peer?.screen &&
        this.media().screenAllowed &&
        this.rtc.watchControl(user, 'screen')?.watching
      )
        audible.push({ key: 'screen:' + user, stream: peer.screen, muted: audio.deafened })
    }
    return audible
  }

  private audio() {
    const { audio, status } = this.view.get()
    if (status !== 'joined') return
    const muted = audio.muted || this.silenced(this.me)
    if (muted !== this.rtc.muted) this.rtc.setMuted(muted)
    this.send({
      type: 'voice_audio',
      muted,
      deafened: audio.deafened,
      camera: !!this.rtc.videoTrack,
      screen: this.rtc.sharing,
    })
  }

  toggleMute() {
    if (this.silenced(this.me) || this.view.get().status !== 'joined') return
    this.view.set(s => ({ ...s, audio: toggleMicAudio(s.audio) }))
    this.audio()
    callControl(this.view, this.view.get().audio.muted ? 'mute' : 'unmute')
  }

  toggleDeafen() {
    if (this.view.get().status !== 'joined') return
    this.view.set(s => ({ ...s, audio: toggleDeafenAudio(s.audio) }))
    this.audio()
    callControl(this.view, this.view.get().audio.deafened ? 'deafen' : 'undeafen')
  }

  async camera() {
    if (!this.canPublish() || !this.media().cameraAllowed) return
    const generation = this.generation
    try {
      await this.rtc.camera(!this.rtc.videoTrack)
    } catch {
      if (generation === this.generation)
        this.view.set(s => ({ ...s, error: 'Could not open the camera.' }))
    }
  }

  private canPublish() {
    return this.rights.video && !this.silenced(this.me) && this.view.get().status === 'joined'
  }

  // CallBanner already owns the shared setup dialog. A revoked or superseded
  // seat must never consume an old dialog's confirmation.
  chooseShare() {
    if (!this.canPublish() || !this.media().screenAllowed || this.view.get().choosing) return
    const replacing = this.rtc.sharing
    const start = () => {
      if (this.setup !== start || replacing !== this.rtc.sharing) return
      this.setup = null
      if (!this.canPublish() || !this.media().screenAllowed) return
      const capture = ++this.capture
      this.view.set(s => ({ ...s, error: null, choosing: true }))
      const picked = replacing ? this.rtc.changeShare() : this.rtc.share(true)
      void picked
        .catch(() => {
          if (capture === this.capture)
            this.view.set(s => ({ ...s, error: 'Could not share this screen.' }))
        })
        .finally(() => {
          if (capture === this.capture) this.view.set(s => ({ ...s, choosing: false }))
        })
    }
    this.setup = start
    useShareSetup.setState({ start })
  }

  private cancelSetup() {
    ++this.capture
    if (this.setup && useShareSetup.getState().start === this.setup)
      useShareSetup.setState({ start: null })
    this.setup = null
    if (this.view.get().choosing) this.view.set(s => ({ ...s, choosing: false }))
  }

  stopShare() {
    this.cancelSetup()
    void this.rtc.share(false)
  }

  private applyModeration() {
    for (const user of this.view.get().users) {
      if (user === this.me || !this.silenced(user)) continue
      for (const source of ['camera', 'screen'] as const) {
        const watch = this.rtc.watchControl(user, source)
        if (watch?.watching) watch.set(false)
      }
    }
    if (this.silenced(this.me)) {
      this.stopShare()
      void this.rtc.camera(false)
      this.view.set(s => ({ ...s, audio: { ...s.audio, muted: true, restoreMute: true } }))
      if (this.view.get().status === 'joined' && !this.rtc.muted) this.rtc.setMuted(true)
    }
    this.view.set(s => ({ ...s, tick: s.tick + 1 }))
  }

  toggleHand() {
    const { stage, status } = this.view.get()
    if (status !== 'joined' || !stage?.live) return
    const action = stage.hands.includes(this.me) ? 'lower_hand' : 'raise_hand'
    this.send({ type: 'voice_stage', channel_id: this.room.channel, action: { action } })
  }

  stepDown() {
    const { stage, status } = this.view.get()
    if (status !== 'joined' || !stage?.live || !stage.speakers.includes(this.me)) return
    this.send({
      type: 'voice_stage',
      channel_id: this.room.channel,
      action: { action: 'move_down', username: this.me },
    })
  }

  private heard(raw: unknown) {
    if (this.sfu.heard(raw)) return
    const parsed = decode.WsEvent.parse(raw)
    if (!parsed.ok) return
    const ev = parsed.value
    const { server, channel } = this.room
    const { status, users } = this.view.get()
    // Establishing a subscription starts with a resync, before the first
    // roster. A gap once the mesh is live must close every peer immediately.
    if (
      ev.type === 'error' ||
      (ev.type === 'resync' && status === 'joined') ||
      (ev.type === 'server_deleted' && ev.name === server) ||
      ((ev.type === 'member_left' || ev.type === 'member_kicked') &&
        ev.server === server &&
        ev.username === this.me)
    )
      return this.leave(LOST)
    if (!('channel_id' in ev) || ev.channel_id !== channel) return
    if (ev.type === 'rtc_signal') {
      if (
        ev.dm_id !== null ||
        ev.to !== this.me ||
        ev.from === this.me ||
        status !== 'joined' ||
        !users.includes(ev.from)
      )
        return
      const payload = readPayload(ev.payload)
      if (payload) {
        const generation = this.generation
        void this.rtc.onSignal(ev.from, payload, { channelId: channel }).catch(() => {
          if (generation === this.generation) this.leave(LOST)
        })
      }
      return
    }
    if (ev.type === 'voice_ended') {
      if (ev.dm_id === null && (ev.server === server || ev.dm_users?.includes(this.me)))
        this.leave(LOST)
      return
    }
    if (!('server' in ev) || ev.server !== server) return
    if (ev.type === 'channel_deleted') return this.leave(LOST)
    if (ev.type === 'voice_state') {
      if (!this.sentJoin) return
      if (!ev.users.includes(this.me)) {
        if (status === 'joined') this.leave(LOST)
        return
      }
      if (ev.users.length > VOICE_USER_LIMIT_MAX) return this.leave(LOST)
      this.renew()
      const next = new Set(ev.users.filter(participant))
      for (const marks of [this.staff, this.forced, this.rosterMute])
        for (const user of marks) if (!next.has(user)) marks.delete(user)
      if (ev.audio) {
        this.rosterMute.clear()
        for (const seat of ev.audio)
          if (seat.muted && next.has(seat.username)) this.rosterMute.add(seat.username)
      }
      this.view.set(s => ({ ...s, status: 'joined', users: [...next] }))
      try {
        this.rtc.sync([...next])
      } catch {
        this.leave(LOST)
      }
    } else if (ev.type === 'voice_audio' && users.includes(ev.username)) {
      if (ev.muted) this.rosterMute.add(ev.username)
      else this.rosterMute.delete(ev.username)
      this.rtc.noteMuted(ev.username, ev.muted)
    } else if (ev.type === 'voice_muted' || ev.type === 'voice_stage') {
      if (ev.type === 'voice_stage') this.view.set(s => ({ ...s, stage: ev.stage }))
      else {
        if (!users.includes(ev.username)) return
        const marks = ev.staff ? this.staff : this.forced
        if (ev.muted) marks.add(ev.username)
        else marks.delete(ev.username)
      }
      this.applyModeration()
    }
  }

  dispose() {
    this.leave()
    this.rtc.dispose()
  }
}
