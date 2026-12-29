import { revokeOnLeaving } from './own_loads'
import { clientOnly } from './instances'
import { createApi } from './api'
import { guestSessionHeaders, postGuest } from './guest_chat'
import { readLocal, writeLocal } from './instances'
import { findMessageLinks } from './message_links'
import { RtcManager, JoinAborted } from './rtc'
import { voiceStatus, voiceStatusText, type SeatAudio } from './voice_status'
import type { MessageLocation, RoomVoiceMsg, VoiceMsg, WsEvent } from './types'
import { RoomVoiceSeat } from './visit/room_voice'
import { GuestMicSounds, watchPushMute } from './call_sounds'
import {
  frameChannelKey,
  parentOrigin,
  type WidgetMode,
  type WidgetRoom,
  type WidgetRoomMetadata,
} from './widgets'
import { deadlineList } from './deadline_list'
import { asVisitMessage } from './visit/room_visits'
import { sameSecret, Secret, TO_REQUEST } from './secret'
import { readToken, writeToken } from './client/credentials'
import { time } from './platform/time'
import { deviceMic } from './mic'
import { VoiceDevices } from './voice_devices'
import { micGate } from './mic_gate'
import { PLAIN_SHARE } from './screen'
import type { PressAction } from './voice_input'
import { WS_PROTOCOL, readSocket, sendCommand } from './ws_protobuf'
import type { QuickAnswers } from './onboarding_steps'
import { decode, ops, type WidgetForumPage } from './api/gen'
import { arr, int, obj, opt, str, tagged, type Infer, type Parsed } from './schema'
import type { Cancel } from './clock'
import { cleanServers } from './ice'
import { webProxy } from './net/browser'
import { loadPermissionRules } from './perms_load'
import { refusalOf, statusOf } from './api_errors'
import { slowModeRefusal, slowRefusalWait } from './slowmode'
import { SLOWMODE_MAX } from './rules'
import { Restart } from './ws_restart'
import { versioned } from './settings'
import { TrustHolder } from './trust/holder'

// The widget socket's own frames, besides the realtime events it passes on.
const WIDGET_FRAME = tagged('type', {
  widget_ready: obj({ name: str() }),
  widget_refresh: obj({}),
  widget_mutes: obj({ users: arr(str()), staff: opt(arr(str())) }),
})

type Event = WsEvent | Infer<typeof WIDGET_FRAME>

const readEvent = (value: unknown): Parsed<Event> => {
  const tag =
    typeof value === 'object' && value !== null ? (value as { type?: unknown }).type : null
  return typeof tag === 'string' && tag.startsWith('widget_')
    ? WIDGET_FRAME.parse(value)
    : decode.WsEvent.parse(value)
}

const roomRevision = (room: WidgetRoomMetadata) => ({
  'X-Widget-Room-Revision': frameChannelKey(room) + '.' + (room.sensitive ? '1' : '0'),
})

const roomChanged = (error: unknown) => statusOf(error) === 412

const metadataOf = (room: WidgetRoomMetadata): WidgetRoomMetadata => ({
  server: room.server,
  channel_id: room.channel_id,
  kind: room.kind,
  sensitive: room.sensitive,
  ...(room.room_channel == null ? {} : { room_channel: room.room_channel }),
})

const waitRecord = versioned(
  1,
  obj({ until: int({ min: 1 }) }).map(r => r.until),
  until => ({ until }),
  0
)
const activeWait = (until: number, now: number) =>
  until > now && until <= now + SLOWMODE_MAX * 1000 ? until : 0

const OPEN = 1
type ForumPosition = { post?: string; cursor?: string }

export class WidgetConnection {
  private api = createApi(location.origin + '/api', 'omit')
  // The instance's discovery document, which says whether it asks for trust tokens.
  private instance: unknown = null
  // The widget's trust tokens: its viewer's or its guest's, kept with the widget's sign-in.
  private readonly trust = new TrustHolder({
    origin: () => location.origin,
    info: () => this.instance,
    place: { scoped: key => `${this.storageKey}:${key}` },
    signedIn: () => this.api.signedIn(),
    challenge: (ask, headers, signal) => this.api.trustChallenge(ask, headers, signal),
    redeem: (body, headers, signin, signal) => this.api.trustToken(body, headers, signin, signal),
  })
  private socket: WebSocket | null = null
  private legacy = false
  private opening = 0
  // The trust token the socket signed in with.
  private socketTrust: string | null = null
  private readonly restart = new Restart()
  private ticket = ''
  private parent = parentOrigin()
  private readonly storageKey: string
  private token: Secret | null
  private grant: Secret | null
  private draftChannel: number | string | null = null
  private slow = new Map<string, number>()
  private heldDraft: {
    channel: number | string
    account: string | null
    text: string
    expired: boolean
  } | null = null
  draft = { text: '' }
  account: string | null = null
  private stopped = false
  private sequence = 0
  private interval: Cancel | null = null
  private deadlines = deadlineList(time(), () => {
    if (this.stopped || !this.room) return
    this.room = { ...this.room, messages: this.deadlines.live(this.room.messages) }
    this.changed()
  })
  private ice: RTCConfiguration = { iceServers: [] }
  readonly devices = new VoiceDevices(null)
  private sounds = new GuestMicSounds()
  private offPushMute?: Cancel
  private readonly mic = deviceMic(micGate, () => this.devices)
  readonly rtc = new RtcManager({
    send: msg => this.signal(msg),
    ice: () => this.ice,
    gate: micGate,
    mic: this.mic,
    screen: PLAIN_SHARE,
  })
  // A guest's seat in the voice channel of a published P2P server's frame.
  readonly roomVoice = new RoomVoiceSeat({
    mic: this.mic,
    send: msg => this.signal(msg),
    name: () => this.name || null,
    ice: () => this.guestIce(),
  })
  readonly hideSend = new URLSearchParams(location.search).get('send') === 'off'
  metadata: WidgetRoomMetadata | null = null
  room: WidgetRoom | null = null
  forum: WidgetForumPage | null = null
  private forumHistory: ForumPosition[] = []
  private forumDeadlines = deadlineList(time(), () => {
    if (this.stopped || !this.forum) return
    this.forum = this.liveForum(this.forum)
    this.changed()
  })
  linkCards = new Map<number, MessageLocation>()
  mode: WidgetMode | null = null
  name = ''
  error = ''
  loaded = false
  storage = true
  joining = false
  inVoice = false
  userMuted = false
  silenced: string[] = []
  // Of those, whom staff muted (the rest are timed out).
  staffMuted: string[] = []
  // What people in the call say about their own mic and sound, when not the default.
  audio: Record<string, SeatAudio> = {}

  constructor(
    private id: string,
    private redraw: () => void,
    private canView: (room: WidgetRoomMetadata, account: string | null) => boolean = () => true
  ) {
    this.rtc.onChange = redraw
    this.rtc.heardMuted = user => this.audio[user]?.muted === true
    this.storageKey = 'rchat_widget:' + id + ':' + this.parent
    this.api.trust = this.trust
    this.trust.account = () => this.account
    this.token = readToken(this.storageKey)
    this.grant = readToken(this.storageKey + ':grant')
    const storageKey = 'rchat_widget_storage'
    this.storage = writeLocal(storageKey, '1') && readLocal(storageKey) === '1'
    if (this.storage) writeLocal(storageKey, null)
  }
  private get path() {
    return '/widgets/' + encodeURIComponent(this.id)
  }
  private get scope() {
    return { 'X-Widget-Session': this.ticket, 'X-Widget-Parent': this.parent ?? '' }
  }
  private get headers() {
    return {
      ...this.scope,
      ...(!this.token && this.metadata
        ? guestSessionHeaders({ api: this.api }, this.metadata.server, this.storageKey)
        : {}),
    }
  }
  // This is the viewer's own session. No cookie, guest credential or P2P bridge identity
  // can become a hosted member. Room discovery and the regular join both check access.
  async quickSetup(server: string, signal: AbortSignal) {
    if (!this.canJoin(server)) return null
    return this.api.call(ops.get_onboarding, { path: { name: server }, signal })
  }
  private canJoin(server: string) {
    return (
      !this.stopped &&
      !this.hideSend &&
      this.signedIn &&
      !this.ofRoom &&
      this.mode === 'public_chat' &&
      this.room?.server === server &&
      this.room.quick_join
    )
  }
  async quickJoin(server: string, account: string, onboarding: QuickAnswers) {
    if (!this.canJoin(server) || account !== this.account) throw Error('Open this server again.')
    const api = this.api
    const result = await api.call(ops.join_server, {
      path: { name: server },
      body: { onboarding, widget: true },
    })
    if (this.stopped || api !== this.api || this.room?.server !== server)
      throw Error('Open this server again.')
    await this.refresh()
    return result.gate?.state ?? 'in'
  }
  get signedIn() {
    return this.account !== null
  }
  // The frame of a published P2P server: an account holds nothing more in it than a guest.
  get ofRoom() {
    return this.id.startsWith('r')
  }
  private liveForum(page: WidgetForumPage) {
    return this.forumDeadlines.scan(keep => {
      const posts = page.posts.filter(p => keep(p.expires_at))
      const messages = posts.length ? page.messages.filter(m => keep(m.expires_at)) : []
      return { ...page, posts, messages }
    })
  }
  get forumPosition(): ForumPosition {
    return this.forumHistory.at(-1) ?? {}
  }
  async browseForum(next: ForumPosition | 'back' | 'list') {
    if (this.stopped || this.room?.kind !== 'forum' || !this.forum) return
    if (next === 'list') this.forumHistory = []
    else if (next === 'back') this.forumHistory.pop()
    else this.forumHistory.push(next)
    this.forum = null
    this.forumDeadlines.clear()
    this.changed()
    await this.refresh()
  }
  private changed() {
    if (!this.stopped) this.redraw()
  }
  async start() {
    try {
      if (clientOnly() || !this.parent || !/^r?[a-f0-9]{32}$/.test(this.id)) throw Error()
      await this.learnTrust()
      const key = new URLSearchParams(location.hash.slice(1)).get('key')
      const session = await this.api.call(ops.open, {
        path: { id: this.id },
        body: { parent: this.parent, read_key: key },
      })
      if (this.stopped) return
      this.ticket = session.ticket
      this.mode = session.mode
      this.api.setToken(this.token)
      this.api.setGrants(this.grant ? { widget: this.grant } : {})
      await this.refresh()
      if (!this.stopped) this.interval = time().every(30000, () => void this.refresh())
    } catch {
      if (!this.stopped) {
        this.loaded = true
        this.error = 'This widget is unavailable.'
        this.changed()
      }
    }
  }
  // Re-evaluate when local viewing settings change. Only authorized room metadata reaches
  // canView. A blocked room has no view request, live subscription or media connection.
  async refresh(reconnect = true, retryRevision = true) {
    const seq = ++this.sequence
    const token = this.token
    if (this.metadata && !this.canView(this.metadata, this.account)) this.hideContent()
    try {
      if (token && !this.account) {
        const me = await this.api.me()
        if (this.stopped || this.sequence !== seq) return
        this.account = me.username
        if (!this.mayRestore(me.username)) this.heldDraft = null
      }
      const metadata = await this.api.call(ops.metadata, {
        path: { id: this.id },
        headers: this.scope,
      })
      if (this.stopped || this.sequence !== seq) return
      this.metadata = metadataOf(metadata)
      this.loaded = true
      if (!this.canView(this.metadata, this.account)) {
        this.hideContent()
        return
      }
      const { room_messages: shown, ...view } = await this.api.call(ops.view, {
        path: { id: this.id },
        headers: { ...this.headers, ...roomRevision(metadata) },
      })
      if (this.stopped || this.sequence !== seq) return
      // A P2P server's messages are numbered here, in the order its bridge shows them.
      const room = {
        ...view,
        ...(view.room_channel == null
          ? {}
          : { messages: (shown ?? []).map((m, i) => asVisitMessage(m, i + 1)) }),
      }
      const confirmed = metadataOf(room)
      this.metadata = confirmed
      if (!this.canView(confirmed, this.account)) {
        this.hideContent()
        return
      }
      const channel = frameChannelKey(room)
      if (this.room && (this.room.kind !== room.kind || frameChannelKey(this.room) !== channel))
        this.hideContent()
      if (room.kind === 'forum') {
        const query = this.forumPosition
        let page: WidgetForumPage
        try {
          page = await this.api.call(ops.widget_forum_posts, {
            path: { id: this.id, channel: String(channel) },
            query,
            headers: { ...this.headers, ...roomRevision(confirmed) },
          })
        } catch (error) {
          // A selected post disappeared. Re-open the list through the same access checks.
          if (!this.stopped && this.sequence === seq && query.post && statusOf(error) === 404) {
            this.hideContent()
            await this.refresh(reconnect, retryRevision)
            return
          }
          throw error
        }
        if (this.stopped || this.sequence !== seq) return
        if (!this.canView(confirmed, this.account)) {
          this.hideContent()
          return
        }
        this.forum = this.liveForum(page)
      }
      if (this.draftChannel !== channel) this.draft = { text: '' }
      this.draftChannel = channel
      if (this.heldDraft && this.heldDraft.channel !== channel) this.heldDraft = null
      if (!this.room || frameChannelKey(this.room) !== channel) this.linkCards = new Map()
      this.room = { ...room, messages: this.deadlines.live(room.messages) }
      this.restoreWait(channel)
      this.rtc.setMediaChoices({
        cameraAllowed: room.video_off !== true,
        screenAllowed: room.screen_share_off !== true,
      })
      void this.loadLinkCards(room, confirmed, seq, retryRevision)
      if (!this.token && !room.participate && (this.inVoice || this.joining)) this.release()
      if (this.ofRoom && !room.participate) this.roomVoice.leave()
      if (reconnect && !this.socket) this.connect()
    } catch (error) {
      if (this.stopped || this.sequence !== seq || this.expired(token, error)) return
      const rediscover = retryRevision && roomChanged(error)
      const status = statusOf(error)
      const retry = status !== null && (status === 0 || status === 429 || status >= 500)
      await this.resetView(seq, reconnect, rediscover, retry || rediscover)
      return
    }
    this.changed()
  }
  // A changed room label closes the content and discovers the room once more.
  private async resetView(seq: number, reconnect: boolean, rediscover: boolean, keepDraft = false) {
    if (this.stopped || this.sequence !== seq) return
    this.metadata = null
    this.loaded = true
    this.hideContent(keepDraft)
    if (rediscover) await this.refresh(reconnect, false)
  }
  // Notices that arrive during a refresh lead to one more once it ends.
  private live: Promise<void> | null = null
  private liveAgain = false
  private liveRefresh() {
    if (this.live) {
      this.liveAgain = true
      return
    }
    this.live = this.refresh().finally(() => {
      this.live = null
      if (!this.liveAgain || this.stopped) return
      this.liveAgain = false
      this.liveRefresh()
    })
  }
  private async loadLinkCards(
    room: WidgetRoom,
    metadata: WidgetRoomMetadata,
    seq: number,
    retryRevision: boolean
  ) {
    const token = this.token
    const ids = new Set<number>()
    // Nothing of a P2P server is previewed.
    if (room.room_channel != null) return
    for (const message of room.messages) {
      if (message.no_previews) continue
      for (const { id, place } of findMessageLinks(message.content, [location.origin])) {
        if (
          place.kind === 'channel' &&
          place.server === room.server &&
          place.channelId === room.channel_id
        )
          ids.add(id)
      }
    }
    const pending = [...ids]
    // The previews shown keep their place until the new answer replaces them all.
    const cards = new Map<number, MessageLocation>()
    for (let i = 0; i < pending.length; i += 50) {
      if (this.stopped || this.sequence !== seq || !this.canView(metadata, this.account)) return
      try {
        const found = await this.api.call(ops.locations, {
          path: { id: this.id },
          body: { ids: pending.slice(i, i + 50) },
          headers: { ...this.scope, ...roomRevision(metadata) },
        })
        if (this.stopped || this.sequence !== seq || !this.canView(metadata, this.account)) return
        for (const card of found) cards.set(card.id, card)
      } catch (error) {
        if (this.sequence !== seq || this.expired(token, error)) return
        if (roomChanged(error)) await this.resetView(seq, true, retryRevision, true)
        return // The link remains usable when its preview is unavailable.
      }
    }
    this.linkCards = cards
    this.changed()
  }
  updateViewing() {
    if (!this.metadata || this.stopped) return
    if (!this.canView(this.metadata, this.account)) {
      this.sequence++
      this.hideContent()
    } else if (!this.room) void this.refresh()
  }
  private hideContent(keepDraft = false) {
    if (!keepDraft) {
      this.draft = { text: '' }
      this.draftChannel = null
    }
    this.deadlines.clear()
    this.forumDeadlines.clear()
    this.forumHistory = []
    this.forum = null
    this.room = null
    this.linkCards = new Map()
    this.closeSocket()
    this.release()
    this.changed()
  }
  // What the instance says about trust tokens; an instance that can't say asks for none.
  private async learnTrust() {
    try {
      this.instance = await this.api.instanceDocument()
      if (this.trust.advertised()) await this.api.getSettings()
    } catch {
      this.instance = null
    }
  }
  // The socket signs in with a trust token where the instance asks for one, solved first when
  // none is held.
  private connect() {
    const turn = (this.opening += 1)
    const trust = this.trust.socketToken()
    if (!trust) return this.open(null)
    void trust
      .catch(() => null)
      .then(trust => {
        if (!this.stopped && turn === this.opening && !this.socket) this.open(trust)
      })
  }
  private open(trust: string | null) {
    const url = new URL('/api/v1/ws', location.href)
    url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:'
    url.searchParams.set('widget', this.id)
    const ws = this.api.socket(url.href, this.legacy ? undefined : WS_PROTOCOL)
    ws.binaryType = 'arraybuffer'
    this.socket = ws
    this.socketTrust = trust
    let restarting = false
    let opened = false
    ws.onopen = () => {
      if (this.socket !== ws) return
      opened = true
      sendCommand(
        ws,
        JSON.stringify({
          ...(ws.protocol === WS_PROTOCOL ? { type: 'widget_auth' } : {}),
          ticket: this.ticket,
          parent: this.parent,
          token: this.token?.reveal(TO_REQUEST) ?? null,
          grant: this.token ? null : (this.grant?.reveal(TO_REQUEST) ?? null),
          ...(trust ? { trust } : {}),
          ...(trust && !this.token ? { client: this.trust.clientId() } : {}),
        })
      )
    }
    ws.onmessage = e => {
      if (this.socket !== ws) return
      let raw: unknown
      try {
        raw = readSocket(ws, e.data)
      } catch {
        return
      }
      if (this.trustFrame(raw)) return
      if (
        this.restart.accept(raw, () => {
          if (this.stopped || this.socket !== ws) return
          restarting = true
          ws.close()
        })
      )
        return
      const read = readEvent(raw)
      if (!read.ok) return
      const event = read.value
      switch (event.type) {
        case 'widget_ready':
          this.name = event.name
          // Catch room and permission changes between the first view and the live subscription.
          void this.refresh(false)
          break
        case 'widget_refresh':
          this.liveRefresh()
          return
        case 'voice_state':
          if (!this.room || event.channel_id !== this.room.channel_id) return
          this.room = { ...this.room, users: event.users }
          this.audio = Object.fromEntries(
            Object.entries(this.audio).filter(([u]) => event.users.includes(u))
          )
          if (this.joining && this.rtc.active() && event.users.includes(this.name)) {
            this.inVoice = true
            this.joining = false
            this.offPushMute = watchPushMute(
              () => this.userMuted || this.silenced.includes(this.name),
              muted => this.sounds.change(this.devices, muted)
            )
          }
          if (this.inVoice) this.rtc.sync(event.users)
          break
        case 'rtc_signal':
          void this.rtc.onSignal(event.from, event.payload, {
            channelId: event.channel_id,
            dmId: event.dm_id,
          })
          return
        case 'room_voice':
        case 'room_rtc':
          this.roomVoice.heard(event)
          return
        case 'widget_mutes':
          this.staffMuted = Array.isArray(event.staff) ? event.staff : []
          this.updateMutes(event.users)
          break
        case 'voice_muted':
          this.staffMuted = [
            ...this.staffMuted.filter(u => u !== event.username),
            ...(event.muted && event.staff === true ? [event.username] : []),
          ]
          this.updateMutes([
            ...this.silenced.filter(u => u !== event.username),
            ...(event.muted ? [event.username] : []),
          ])
          break
        case 'voice_audio': {
          if (!this.room || event.channel_id !== this.room.channel_id) return
          const { [event.username]: _was, ...rest } = this.audio
          const audio = { muted: event.muted === true, deafened: event.deafened === true }
          this.audio = audio.muted || audio.deafened ? { ...rest, [event.username]: audio } : rest
          this.rtc.noteMuted(event.username, audio.muted)
          break
        }
        case 'error':
          this.error = event.message
          break
      }
      this.changed()
    }
    ws.onclose = () => {
      if (this.socket !== ws) return
      this.restart.clear()
      this.socket = null
      if (!opened && !this.legacy && !this.stopped) {
        this.legacy = true
        this.open(trust)
        return
      }
      this.name = ''
      this.roomVoice.lost()
      if (this.inVoice || this.joining) {
        this.error ||= 'Voice disconnected.'
        this.release()
      }
      // A scheduled move can reconnect at once. The timer retries unexpected closes.
      void this.refresh(restarting)
      this.changed()
    }
  }
  private signal(msg: VoiceMsg | RoomVoiceMsg) {
    if (this.socket?.readyState !== OPEN) return false
    sendCommand(this.socket, JSON.stringify(msg))
    return true
  }
  private updateMutes(users: string[]) {
    this.silenced = users
    if (this.rtc.active() && this.rtc.muted !== (this.userMuted || users.includes(this.name)))
      this.rtc.setMuted(this.userMuted || users.includes(this.name))
  }
  // The instance's STUN servers, the ICE configuration of a guest.
  private async guestIce(): Promise<RTCConfiguration> {
    const info = await this.api.discovery()
    return { iceServers: info.ice?.stun?.length ? [{ urls: info.ice.stun }] : [] }
  }

  async join() {
    const room = this.room,
      ws = this.socket
    if (this.ofRoom) {
      if (room?.participate && room.kind === 'voice' && room.room_channel != null && ws)
        await this.roomVoice.join(room.server, room.room_channel)
      return
    }
    if (
      !room?.participate ||
      room.kind !== 'voice' ||
      !this.name ||
      this.joining ||
      this.inVoice ||
      !ws
    )
      return
    this.joining = true
    this.error = ''
    this.changed()
    try {
      const policyDocument = document as Document & {
        permissionsPolicy?: { allowsFeature: (feature: string) => boolean }
        featurePolicy?: { allowsFeature: (feature: string) => boolean }
      }
      const policy = policyDocument.permissionsPolicy ?? policyDocument.featurePolicy
      if (policy && !policy.allowsFeature('microphone'))
        throw Error('The host page must allow microphone access for this voice frame.')
      if (!navigator.mediaDevices?.getUserMedia)
        throw Error(
          'Microphone access requires a secure connection and permission from the host page.'
        )
      if (webProxy.read()) await loadPermissionRules()
      const info = await this.api.discovery()
      const iceServers: RTCIceServer[] = info.ice?.stun?.length ? [{ urls: info.ice.stun }] : []
      if (this.token && info.ice?.turn) {
        const turn = await this.api.call(ops.ice, {})
        iceServers.push(...cleanServers(turn.ice_servers))
      }
      if (this.socket !== ws || !this.joining) return
      this.ice = { iceServers }
      await this.rtc.join(this.name, { channelId: room.channel_id })
      if (this.socket !== ws || !this.joining || !this.rtc.active()) return
      const audio = { muted: this.userMuted, deafened: false }
      if (!this.signal({ type: 'voice_join', channel_id: room.channel_id, ...audio }))
        throw Error('Voice disconnected.')
    } catch (e) {
      if (this.socket !== ws || e instanceof JoinAborted) return
      this.error = e instanceof Error ? e.message : 'Could not join voice.'
      this.release()
      this.changed()
    }
  }
  mute() {
    if (!this.inVoice || this.silenced.includes(this.name)) return
    this.userMuted = !this.userMuted
    this.rtc.setMuted(this.userMuted)
    this.sounds.change(this.devices, this.userMuted)
    this.signal({ type: 'voice_audio', muted: this.userMuted, deafened: false })
    this.changed()
  }
  private release() {
    this.offPushMute?.()
    this.offPushMute = undefined
    this.sounds.close()
    this.roomVoice.leave()
    this.inVoice = false
    this.joining = false
    this.userMuted = false
    this.silenced = []
    this.staffMuted = []
    this.audio = {}
    this.rtc.leave()
  }
  // What the list in the frame says about someone's mic and sound.
  statusOf(user: string): string[] {
    const own = user === this.name
    const peer = own ? undefined : this.rtc.peer(user)
    const { mic, sound } = voiceStatusText(
      voiceStatus({
        self: own && this.inVoice,
        selfAudio: { muted: this.userMuted, deafened: false, restoreMute: false },
        live: peer ? { muted: peer.muted } : null,
        roster: this.audio[user] ?? null,
        forced: this.staffMuted.includes(user)
          ? 'staff'
          : this.silenced.includes(user)
            ? 'timeout'
            : null,
      }),
      own
    )
    return [mic, sound].filter((t): t is string => t !== null)
  }
  // A widget socket can't change its token: on `trust_low` a new one is solved for the next
  // sign-in, which the server asks for with `reconnect`; a refused token is dropped.
  private trustFrame(raw: unknown): boolean {
    const frame = raw as { type?: unknown; reason?: { kind?: unknown } } | null
    if (frame?.type === 'trust_low') {
      void this.trust.fresh('socket', this.socketTrust)
      return true
    }
    if (frame?.type === 'error' && frame.reason?.kind === 'trust_required') {
      if (this.trust.token('general')?.token === this.socketTrust)
        this.trust.setToken('general', null)
      return true
    }
    return false
  }
  private closeSocket() {
    this.opening += 1
    this.restart.clear()
    const ws = this.socket
    this.socket = null
    this.name = ''
    if (ws) {
      ws.onclose = null
      ws.onmessage = null
      ws.close()
    }
  }
  // A press of a voice key: the widget mutes and leaves; it has no deafen or camera.
  voiceAction(action: PressAction) {
    switch (action) {
      case 'toggleMute':
        return this.mute()
      case 'disconnect':
        return this.leave()
      case 'toggleDeafen':
      case 'toggleCamera':
        return
    }
  }

  leave() {
    this.closeSocket()
    this.release()
    void this.refresh()
  }
  get canPost() {
    return this.room?.kind === 'text' && this.room.participate && !this.hideSend
  }
  private waitKey(channel: number | string) {
    return this.storageKey + ':slow:' + JSON.stringify([this.account, channel])
  }
  private restoreWait(channel: number | string) {
    const now = time().now()
    for (const [key, until] of this.slow) if (!activeWait(until, now)) this.slow.delete(key)
    if (!this.storage) return
    const key = this.waitKey(channel)
    const saved = readLocal(key)
    if (saved === null) return
    const until = activeWait(waitRecord.decode(saved), now)
    if (until) this.slow.set(key, Math.max(until, this.slow.get(key) ?? 0))
    else writeLocal(key, null)
  }
  get slowUntil() {
    return this.room
      ? activeWait(this.slow.get(this.waitKey(frameChannelKey(this.room))) ?? 0, time().now())
      : 0
  }
  replyTarget(id: number) {
    return this.canPost
      ? this.room?.messages.find(m => m.id === id && m.kind === 'user')
      : undefined
  }
  async send(content: string, reply?: number) {
    const room = this.room
    if (!room || !this.canPost) throw Error('Posting is unavailable.')
    const wait = slowModeRefusal(this.slowUntil, time().now())
    if (wait) throw wait
    const api = this.api
    const token = this.token
    const body = { content, reply_to: reply }
    try {
      if (token)
        await this.api.call(ops.widget_post, { path: { id: this.id }, body, headers: this.headers })
      else
        await postGuest(
          { api: this.api },
          room.server,
          { widget: this.id },
          body,
          this.scope,
          this.storageKey
        )
    } catch (error) {
      const seconds = slowRefusalWait(error)
      if (
        seconds !== null &&
        !this.stopped &&
        this.api === api &&
        this.room?.channel_id === room.channel_id
      ) {
        const key = this.waitKey(room.channel_id)
        const until = Math.max(this.slowUntil, time().now() + seconds * 1000)
        this.slow.set(key, until)
        if (this.storage) writeLocal(key, waitRecord.encode(until))
      }
      this.expired(token, error)
      throw error
    } finally {
      if (sameSecret(this.token, token) && !this.stopped) await this.refresh()
    }
  }
  async unlock(password: string) {
    const { grant } = await this.api.call(ops.widget_guest_access, {
      path: { id: this.id },
      body: { password },
      headers: this.headers,
    })
    this.grant = Secret.from(grant)
    writeToken(this.storageKey + ':grant', this.grant)
    this.api.setGrants(this.grant ? { widget: this.grant } : {})
    await this.refresh()
  }
  async login(username: string, password: string) {
    const previous = this.token
    const { token: issued, user } = await this.api.login({ username, password })
    if (this.stopped || !sameSecret(this.token, previous)) return
    const token = Secret.of(issued)
    writeToken(this.storageKey, token)
    if (!this.mayRestore(user.username)) this.heldDraft = null
    await this.useSession(token, user.username)
  }
  logout() {
    const token = this.token
    this.heldDraft = null
    if (sameSecret(readToken(this.storageKey), token)) writeToken(this.storageKey, null)
    void this.useSession(null, null)
    if (token)
      void revokeOnLeaving(
        time(),
        () => this.api.logout(token),
        line => {
          this.error = line
          this.changed()
        }
      )
  }
  // Other copies of this widget under the same embedding origin share its saved sign-in.
  syncLogin = (event: StorageEvent) => {
    if (!this.storage || (event.key !== this.storageKey && event.key !== null)) return
    const saved = readToken(this.storageKey)
    if (this.stopped || sameSecret(saved, this.token)) return
    if (event.key === null) this.heldDraft = null
    else this.holdDraft(false)
    return this.useSession(saved, null)
  }
  private expired(token: Secret | null, error: unknown) {
    if (
      !token ||
      this.stopped ||
      !token.same(this.token) ||
      !(statusOf(error) === 401 && refusalOf(error).message === 'Unauthorized')
    )
      return false
    const saved = readToken(this.storageKey)
    this.holdDraft(true)
    if (saved && !saved.same(token)) {
      void this.useSession(saved, null)
      return true
    }
    if (token.same(saved)) writeToken(this.storageKey, null)
    void this.useSession(null, null)
    return true
  }
  // Unsent text survives a sign-in change it did not ask for until the person restores or
  // discards it. Another account never gets it.
  private holdDraft(expired: boolean) {
    if (this.draftChannel === null || !this.draft.text.trim()) return
    this.heldDraft = {
      channel: this.draftChannel,
      account: this.account,
      text: this.draft.text,
      expired,
    }
  }
  private mayRestore(account: string | null) {
    const held = this.heldDraft?.account ?? null
    return held === null || account === null || held === account
  }
  get canRestoreDraft() {
    return (
      this.canPost &&
      this.heldDraft !== null &&
      !!this.room &&
      frameChannelKey(this.room) === this.heldDraft.channel &&
      this.mayRestore(this.account)
    )
  }
  get draftExpired() {
    return !!this.heldDraft?.expired
  }
  // What the frame says while it holds text it cannot send here.
  get heldNotice() {
    if (!this.heldDraft || this.canRestoreDraft) return null
    return (
      (this.heldDraft.expired ? 'Your sign-in expired.' : 'Your sign-in changed.') +
      ' Sign in again to send your unsent text.'
    )
  }
  recoverDraft(restore: boolean) {
    if (!this.canRestoreDraft || !this.heldDraft) return
    this.draft = { text: restore ? this.heldDraft.text : '' }
    this.heldDraft = null
    this.changed()
  }
  private useSession(token: Secret | null, account: string | null) {
    this.token = token
    this.account = account
    // A queued guest send keeps the credentials it started with.
    this.api = createApi(location.origin + '/api', 'omit')
    this.api.trust = this.trust
    this.api.setToken(token)
    this.api.setGrants(this.grant ? { widget: this.grant } : {})
    this.metadata = null
    this.hideContent()
    if (this.ticket) return this.refresh()
  }
  destroy() {
    this.stopped = true
    this.deadlines.clear()
    this.forumDeadlines.clear()
    this.interval?.()
    this.rtc.onChange = () => {}
    this.closeSocket()
    this.release()
    this.roomVoice.dispose()
  }
}
