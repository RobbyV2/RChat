import { loaded, onRulesReady, sharedRules } from './perms'
import { nextAttempt, reconnectDelay, type ReconnectTimings } from './backoff'
import { Restart } from './ws_restart'
import { GroupSockets, type GroupEndpoint } from './group_socket'
import { reopenRemote } from './remote/stream'
import { DEFAULT_LIMITS } from './instance_limits'
import type { RoomVoiceMsg, VoiceMsg, WsEvent, WsStatus } from './types'
import type { TypingMsg } from './typing'
import type { ClientMsg } from './api/gen'
import { TO_REQUEST, type Secret } from './secret'
import { cause, label, logError, logWarn } from './log'
import { time } from './platform/time'
import { WS_MESSAGE_MAX, WS_PROTOCOL, readSocket, sendCommand } from './ws_protobuf'
import { decode } from './api/gen'
import type { Cancel } from './clock'
import { renewsOn, reopen, trustFrame, trustRulesLoaded } from './trust/rules'

const secure = (protocol: string) => protocol === 'https:' || protocol === 'wss:'

export function wsUrlFrom(
  base: string | undefined,
  loc?: { protocol: string; host: string },
  basePath = '',
  gateway?: string
): string {
  const target = gateway || base
  if (target) {
    const u = new URL(target)
    return `${secure(u.protocol) ? 'wss' : 'ws'}://${u.host}/api/ws`
  }
  const l = loc as { protocol: string; host: string }
  return `${l.protocol === 'https:' ? 'wss' : 'ws'}://${l.host}${basePath}/api/ws`
}

export { WS_MESSAGE_MAX }

// The message as sent, or null (and logged) when it is too large to send.
export const wsText = (msg: unknown): string | null => {
  const text = JSON.stringify(msg)
  const big = text.length * 3 > WS_MESSAGE_MAX && new TextEncoder().encode(text).length
  if (big && big >= WS_MESSAGE_MAX) {
    logError('not sent: message too large', label((msg as { type?: unknown }).type), big)
    return null
  }
  return text
}

export const mayConnectEarly = (failedAt: number | null, now: number, limited: boolean): boolean =>
  sharedRules().may_connect_early(failedAt === null ? undefined : now - failedAt, limited)

const CONNECTING = 0
const OPEN = 1

export interface WsEndpoints {
  // A new socket to the instance's gateway.
  open: (protocol?: string) => WebSocket
  // Only instance connections may open an additional receive socket.
  groups?: () => GroupEndpoint
  // Whether the instance answers plain requests.
  reachable: () => Promise<boolean>
  // The instance's reconnect timings; the defaults without it.
  timings?: () => ReconnectTimings
  // The trust token the connection signs in with, solved first when none is held; null, at once
  // or later, when the instance asks for none.
  trust?: () => Promise<string | null> | null
  // The device's client id, which a guest's trust token is bound to.
  client?: () => string
}

// What this app supports, announced at sign-in: `e2ee1` takes part in end-to-end encryption.
const CAPS = ['e2ee1']

export class WsClient {
  private ws: WebSocket | null = null
  private legacy = false
  private token: Secret | null = null
  private viewing: string | null = null
  private subs = new Set<string>()
  private rooms: string[] = []
  private grants: Record<string, Secret> = {}
  private stopped = true
  private readonly restart = new Restart()
  private readonly groups = new GroupSockets({
    send: frame => this.send(frame),
    authenticate: (socket, tab) => {
      if (!this.token || this.stopped || this.ws?.readyState !== OPEN) return false
      const text = wsText(this.authFrame(tab))
      if (!text) return false
      sendCommand(socket, text)
      return true
    },
    deliver: event => this.onEvent(event),
    known: id => this.hasGroupMessage(id),
    resync: servers => this.onGroupResync(servers),
    reconnect: () => this.reconnectAfterGap(),
    retryDelay: attempt => {
      const limits = this.endpoints.timings?.() ?? DEFAULT_LIMITS
      return loaded() ? reconnectDelay(attempt, limits) : limits.reconnect_base_ms
    },
    trustLow: () => this.onTrustLow(this.trustToken),
    paused: group => this.onGroupFallback(group),
  })
  private reconnectTimer: Cancel | null = null
  private connectTimer: Cancel | null = null
  private attempt = 0
  private openedAt: number | null = null
  private failedAt: number | null = null
  private limited = false
  private gap: PromiseWithResolvers<boolean> | null = null
  private opening = 0
  // The server said `trust_required` on this socket: its token was refused.
  private trustRefused = false
  private trustToken: string | null = null

  onEvent: (ev: WsEvent) => void = () => {}
  onGroupResync: (servers: string[]) => void = () => this.onEvent({ type: 'resync' })
  onGroupFallback: (group: string) => void = () => {}
  hasGroupMessage: (id: number) => boolean = () => false
  // The server asks for a new token for `current`, the one the socket uses (`trust_low`);
  // answer with `renewTrust`.
  onTrustLow: (current: string | null) => void = () => {}
  // The token the socket signed in with was refused: drop it, a new one is solved to reconnect.
  onTrustRefused: () => void = () => {}
  onStatus: (status: WsStatus) => void = () => {}
  onPoll: () => void = () => {}
  onPasswordChangeRequired: () => void = () => {}

  constructor(private endpoints: WsEndpoints) {}

  retarget(endpoints: WsEndpoints) {
    this.stop()
    this.grants = {}
    this.endpoints = endpoints
  }

  // The session credential the realtime connection signs in with, for the media server's own
  // socket.
  credential(): Secret | null {
    return this.token
  }

  start(token: Secret | null) {
    this.stop()
    this.legacy = false
    this.stopped = false
    this.token = token
    this.connect()
  }

  stop() {
    this.finishGap(false)
    this.stopped = true
    this.token = null
    this.trustToken = null
    this.groups.stop()
    this.restart.clear()
    this.reconnectTimer?.()
    this.connectTimer?.()
    this.reconnectTimer = null
    this.connectTimer = null
    this.attempt = 0
    this.openedAt = null
    this.failedAt = null
    this.limited = false
    const ws = this.ws
    this.ws = null
    ws?.close()
    this.subs.clear()
    this.rooms = []
    this.viewing = null
  }

  private finishGap(open: boolean) {
    this.gap?.resolve(open)
    this.gap = null
  }

  afterGap() {
    return this.gap?.promise
  }

  reconnectAfterGap() {
    const previous = this.ws
    if (this.stopped || !previous || this.gap) return
    this.gap = Promise.withResolvers<boolean>()
    this.groups.disconnect()
    this.ws = null
    previous.close()
    this.onStatus('yellow')
    this.connect()
  }

  ensureConnected() {
    if (this.stopped) return
    const rs = this.ws?.readyState
    if (rs === OPEN || rs === CONNECTING) return
    if (this.reconnectTimer) {
      if (!mayConnectEarly(this.failedAt, time().now(), this.limited)) return
      this.reconnectTimer?.()
      this.reconnectTimer = null
    }
    this.connect()
  }

  setViewing(server: string | null) {
    this.viewing = server
    this.send({ type: 'viewing', server })
  }

  setGrants(grants: Record<string, Secret>) {
    this.grants = grants
  }

  subscribe(servers: string[]) {
    for (const s of servers) this.subs.add(s)
    this.sendSubscribe()
  }

  unsubscribe(server: string) {
    this.leaveGroupServer(server)
    if (this.subs.delete(server)) this.sendSubscribe()
  }

  leaveGroupServer(server: string) {
    this.groups.leave(server)
  }

  get groupEvents() {
    return this.groups.events
  }

  resubscribe() {
    this.sendSubscribe()
  }

  // The published P2P servers this connection follows from outside; sent again when it opens.
  followRooms(publications: string[]) {
    this.rooms = [...publications]
    this.send({ type: 'room_follow', publications: this.rooms })
  }

  private sendSubscribe() {
    const grants = Object.fromEntries(
      Object.entries(this.grants).map(([server, grant]) => [server, grant.reveal(TO_REQUEST)])
    )
    this.send({ type: 'subscribe', servers: [...this.subs], grants })
  }

  sendVoice(msg: VoiceMsg): boolean {
    return this.send(msg)
  }

  sendRoomVoice(msg: RoomVoiceMsg): boolean {
    return this.send(msg)
  }

  sendTyping(msg: TypingMsg) {
    this.send(msg)
  }

  // A signed call frame, relayed to the call's other participants.
  sendCallFrame(msg: Extract<ClientMsg, { type: 'e2ee_call' }>): boolean {
    return this.send(msg)
  }

  // One step of verifying another account, relayed to its devices.
  sendVerify(msg: Extract<ClientMsg, { type: 'e2ee_verify' }>): boolean {
    return this.send(msg)
  }

  sendRemote(host: string, channel_id: number, msg: Record<string, unknown>) {
    return !!this.token && this.send({ type: 'remote', host, channel_id, msg })
  }

  private send(payload: unknown) {
    if (this.ws?.readyState !== OPEN) return false
    const text = wsText(payload)
    if (text === null) return false
    sendCommand(this.ws, text)
    return true
  }

  // Moves the open socket to a new trust token.
  renewTrust(token: string): boolean {
    if (this.ws?.readyState !== OPEN || !trustRulesLoaded()) return false
    sendCommand(this.ws, trustFrame(token))
    this.trustToken = token
    return true
  }

  private connect() {
    if (this.stopped) return
    this.groups.disconnect()
    this.restart.clear()
    const turn = (this.opening += 1)
    const trust = this.endpoints.trust?.() ?? null
    if (!trust) return this.open(null)
    void trust
      .catch(() => null)
      .then(token => {
        if (!this.stopped && turn === this.opening) this.open(token)
      })
  }

  private authFrame(tab: string | null) {
    const trust = this.trustToken
    return {
      type: 'auth',
      token: this.token?.reveal(TO_REQUEST) ?? null,
      caps: tab ? [...CAPS, 'groups'] : CAPS,
      ...(tab ? { tab } : {}),
      ...(trust ? { trust } : {}),
      ...(trust && !this.token ? { client: this.endpoints.client?.() } : {}),
    }
  }

  private open(trust: string | null) {
    this.trustRefused = false
    this.trustToken = trust
    const ws = this.endpoints.open(this.legacy ? undefined : WS_PROTOCOL)
    ws.binaryType = 'arraybuffer'
    let opened = false
    this.ws = ws
    this.connectTimer = time().after(5_000, () => {
      if (this.ws === ws && ws.readyState !== OPEN) ws.close()
    })
    ws.onopen = () => {
      if (this.ws !== ws) return
      opened = true
      this.connectTimer?.()
      this.connectTimer = null
      this.openedAt = time().now()
      this.limited = false
      const tab = this.groups.attach(ws, this.token ? this.endpoints.groups?.() : undefined)
      this.send(this.authFrame(tab))
      if (this.token) this.send({ type: 'viewing', server: this.viewing })
      if (this.subs.size) this.sendSubscribe()
      if (this.rooms.length) this.send({ type: 'room_follow', publications: this.rooms })
      if (this.token) reopenRemote(this)
      this.finishGap(true)
      this.onStatus('green')
    }
    ws.onmessage = e => {
      if (this.ws !== ws) return
      try {
        const raw = readSocket(ws, e.data)
        if (raw === undefined) return
        const type = typeof raw === 'object' && raw !== null && 'type' in raw ? raw.type : null
        if (typeof type === 'string' && trustRulesLoaded() && renewsOn(type)) {
          this.onTrustLow(this.trustToken)
          return
        }
        if (
          this.restart.accept(raw, () => {
            if (this.ws === ws && !this.stopped) this.reconnectAfterGap()
          })
        )
          return
        if (this.groups.accept(raw)) return
        const read = decode.WsEvent.parse(raw)
        if (
          read.ok &&
          read.value.type === 'error' &&
          read.value.reason?.kind === 'trust_required'
        ) {
          this.trustRefused = true
          return
        }
        if (read.ok && read.value.type === 'resync') reopenRemote(this)
        if (read.ok) this.onEvent(read.value)
        else if (!read.unknown) logWarn('ws event not read')
      } catch (err) {
        logError('ws parse', cause(err))
      }
    }
    ws.onclose = e => {
      if (this.ws !== ws || this.stopped) return
      // Browsers fail the handshake if an old gateway ignores the offered
      // subprotocol. Use the ordinary reconnect policy and offer none next.
      if (!opened) this.legacy = true
      this.groups.disconnect()
      this.restart.clear()
      this.finishGap(false)
      this.connectTimer?.()
      this.connectTimer = null
      const how =
        this.endpoints.trust && trustRulesLoaded() ? reopen(e.code, this.trustRefused) : null
      if (how === 'solve') {
        this.groups.stop()
        this.onTrustRefused()
        this.dropped(false)
        return
      }
      if (!loaded()) {
        this.openedAt = null
        this.onStatus('red')
        const off = onRulesReady(() => {
          off()
          if (this.ws === ws && !this.stopped) this.dropped(false)
        })
        return
      }
      switch (sharedRules().socket_action(e.code)) {
        case 'authenticate':
          this.groups.stop()
          this.dropped(false)
          return
        case 'restart':
        case 'retry':
          this.dropped(false)
          return
        case 'slow':
          this.dropped(true)
          return
        case 'password':
          this.groups.stop()
          this.stopped = true
          this.onPasswordChangeRequired()
          break
        case 'wait':
          this.groups.stop()
          break
      }
      this.openedAt = null
      this.onStatus('red')
    }
    ws.onerror = () => ws.close()
  }

  private dropped(limited: boolean) {
    const openFor = this.openedAt === null ? null : time().now() - this.openedAt
    this.openedAt = null
    this.failedAt = time().now()
    this.limited = limited
    this.attempt = nextAttempt(this.attempt, openFor, limited)
    void this.probe()
    this.reconnectTimer = time().after(
      reconnectDelay(this.attempt - 1, this.endpoints.timings?.() ?? DEFAULT_LIMITS),
      () => {
        this.reconnectTimer = null
        this.connect()
      }
    )
  }

  private async probe() {
    const ws = this.ws
    const stale = () => this.stopped || this.ws !== ws || ws?.readyState === OPEN
    try {
      const up = await this.endpoints.reachable()
      if (stale()) return
      if (up) {
        this.onStatus('yellow')
        this.onPoll()
      } else {
        this.onStatus('red')
      }
    } catch {
      if (!stale()) this.onStatus('red')
    }
  }
}
