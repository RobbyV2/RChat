// Extra receive-only sockets negotiated by one authenticated main connection.
// All ordinary commands still go through WsClient. The only outbound frame
// on an extra socket is auth, constructed by WsClient after the URL check.
import { WS_PROTOCOL, readSocket } from './ws_protobuf'
import { isRecord, toBase64Url } from './bytes'
import type { Cancel } from './clock'
import { GroupEvents, type Delivery } from './group_socket/events'
import {
  compareId,
  GROUP_LIMIT,
  groupBase,
  groupHello,
  isStreamType,
  mainHello,
  ping,
  placement,
  readEntry,
  resync,
  SERVER_LIMIT,
} from './group_socket/frames'
import { time } from './platform/time'
import { Restart } from './ws_restart'

export type GroupEndpoint = {
  origin: string
  open(url: string, protocol?: string): WebSocket
}

type Control =
  | { type: 'group_ready'; group: string; servers: string[]; from: string }
  | { type: 'group_fallback'; group: string; after: string }

type Hooks = Delivery & {
  authenticate(socket: WebSocket, tab: string): boolean
  send(frame: Control): boolean
  reconnect(): void
  retryDelay(attempt: number): number
  trustLow(): void
  paused(group: string): void
}

const SILENCE = 75_000
const RETRY_LATER = 300_000
const HELLO_WAIT = 10_000

class Group {
  // The main socket offers the assignment; the group socket confirms
  // registration. Only the intersection can be handed over.
  readonly assigned = new Set<string>()
  readonly registered = new Set<string>()
  readonly handed = new Set<string>()
  readonly restart = new Restart()
  socket: WebSocket | null = null
  position: string | null = null
  retry: Cancel | null = null
  deadline: Cancel | null = null
  failures = 0
  // A group-wide "own" notice on pool recovery has no server list. In
  // that case the authenticated group's hello supplies it.
  awaitingMembers = false

  constructor(readonly key: string) {}

  advance(position: string) {
    if (this.position === null || compareId(position, this.position) > 0) this.position = position
  }

  clear() {
    this.restart.clear()
    this.deadline?.()
    this.retry?.()
    this.deadline = this.retry = null
    this.registered.clear()
    this.handed.clear()
    this.position = null
    const socket = this.socket
    this.socket = null
    socket?.close()
  }
}

export class GroupSockets {
  private readonly groups = new Map<string, Group>()
  readonly events: GroupEvents
  private main: GroupEndpoint | null = null
  private protocol: string | undefined
  private base: string | null = null
  private tab: string | null = null
  private negotiated = false
  private handshake: Cancel | null = null

  constructor(private readonly hooks: Hooks) {
    this.events = new GroupEvents(hooks)
  }

  // Return a tab id only when the observed socket actually belongs to the
  // pinned site. A legacy endpoint or an unavailable RNG stays on main.
  attach(socket: WebSocket, endpoint?: GroupEndpoint) {
    const base = endpoint && groupBase(socket.url, endpoint.origin)
    if (!base || !endpoint) {
      this.stop()
      return null
    }
    if (this.base && this.base !== base) this.stop()
    try {
      this.tab ??= toBase64Url(crypto.getRandomValues(new Uint8Array(16)))
    } catch {
      this.stop()
      return null
    }
    this.base = base
    this.main = endpoint
    this.protocol = socket.protocol === WS_PROTOCOL ? WS_PROTOCOL : undefined
    this.negotiated = false
    // On a reconnect through an older gateway there may be no hello.
    if (this.groups.size) this.handshake = time().after(HELLO_WAIT, () => this.stop())
    return this.tab
  }

  disconnect() {
    this.handshake?.()
    this.handshake = null
    this.main = null
    this.negotiated = false
    for (const group of this.groups.values()) {
      group.handed.clear()
      // Established receivers can keep delivering during a main restart.
      // Do not open or authenticate new sockets until the next main hello.
      if (group.position === null) group.clear()
    }
  }

  stop() {
    this.disconnect()
    for (const group of this.groups.values()) group.clear()
    this.groups.clear()
    this.events.clear()
    this.base = this.tab = null
  }

  private send(frame: Control) {
    try {
      return this.hooks.send(frame)
    } catch {
      return false
    }
  }

  private fallback(group: Group) {
    if (!group.handed.size || group.position === null) return
    group.handed.clear()
    if (!this.send({ type: 'group_fallback', group: group.key, after: group.position })) {
      // A main socket which didn't receive the fallback may still withhold.
      this.hooks.resync([...group.assigned])
      this.hooks.reconnect()
    }
  }

  private ready(group: Group) {
    if (!this.negotiated || group.position === null) return
    const servers = [...group.assigned].filter(s => group.registered.has(s) && !group.handed.has(s))
    if (!servers.length) return
    if (this.send({ type: 'group_ready', group: group.key, servers, from: group.position })) {
      for (const s of servers) group.handed.add(s)
    } else {
      this.fallback(group)
      group.clear()
    }
  }

  private remove(group: Group) {
    this.groups.delete(group.key)
    this.fallback(group)
    group.clear()
  }

  private assignedCount() {
    let count = 0
    for (const group of this.groups.values()) count += group.assigned.size
    return count
  }

  private group(key: string) {
    let group = this.groups.get(key)
    if (!group && this.groups.size < GROUP_LIMIT) {
      group = new Group(key)
      this.events.split = true
      this.groups.set(key, group)
    }
    return group
  }

  private leaveExcept(server: string, keep?: string) {
    for (const group of this.groups.values()) {
      if (group.key === keep) continue
      group.registered.delete(server)
      if (!group.assigned.delete(server)) continue
      if (!group.assigned.size) this.remove(group)
      else group.handed.delete(server)
    }
  }

  leave(server: string) {
    this.leaveExcept(server)
    // A group-wide notice may still be waiting for its first membership
    // snapshot. Do not accept a stale claim for a server just left.
    for (const group of this.groups.values()) {
      if (group.awaitingMembers) this.remove(group)
    }
    this.events.forget(server)
  }

  // Consume private transport frames before the ordinary schema discards
  // extension fields. Legacy and non-message events retain their old path.
  accept(raw: unknown): boolean {
    if (!this.main || !isRecord(raw)) return false
    if (raw.type === 'hello') {
      const parsed = mainHello.parse(raw)
      if (!parsed.ok) {
        if (!this.negotiated) this.stop()
        return true
      }
      this.handshake?.()
      this.handshake = null
      this.negotiated = true
      const next = parsed.value.placement.groups
      const prior = new Set<string>()
      for (const group of this.groups.values()) {
        for (const name of group.assigned) prior.add(name)
        if (!next.some(g => g.key === group.key && g.servers.length)) this.remove(group)
      }
      for (const { key, servers } of next) {
        if (!servers.length) continue
        const group = this.group(key)
        if (!group) continue
        group.awaitingMembers = false
        group.assigned.clear()
        for (const s of servers) group.assigned.add(s)
        this.start(group)
      }
      if (prior.size) this.hooks.resync([...prior])
      return true
    }
    if (!this.negotiated) return false
    if (raw.type === 'placement_changed') {
      const read = placement.parse(raw)
      if (read.ok) {
        const { server, group: key, realtime } = read.value
        const own = realtime === 'own' && key !== null
        if (server) {
          this.leaveExcept(server, own ? key : undefined)
          this.hooks.resync([server])
        }
        if (own) {
          const group = this.group(key)
          if (!group) return true
          if (server && this.assignedCount() < SERVER_LIMIT) group.assigned.add(server)
          if (!server && !group.assigned.size) group.awaitingMembers = true
          if (group.assigned.size || group.awaitingMembers) this.start(group)
          else this.remove(group)
        } else if (!server && key) {
          const group = this.groups.get(key)
          if (group) {
            this.remove(group)
            this.hooks.resync([...group.assigned])
          }
        }
      }
      return true
    }
    if (raw.type === 'resync') {
      if ('servers' in raw) {
        const read = resync.parse(raw)
        if (!read.ok) return false
        if (read.value.servers.length) this.hooks.resync(read.value.servers)
        return true
      }
      // A main inbox gap clears the server's handovers. Restore only
      // confirmed receivers, then let the ordinary global resync run too.
      for (const group of this.groups.values()) {
        group.handed.clear()
        this.ready(group)
      }
      return false
    }
    if (!this.events.split || raw.at === undefined || !isStreamType(raw.type)) return false
    const entry = readEntry(raw)
    if (!entry) return false
    this.events.apply(entry)
    return true
  }

  private wait(group: Group, socket: WebSocket, ms: number) {
    group.deadline?.()
    group.deadline = time().after(ms, () => {
      if (group.socket === socket) this.lost(group, 1006)
    })
  }

  private lost(group: Group, code: number) {
    if (code !== 4404) this.fallback(group)
    group.clear()
    // No group, a replaced receiver, or an authentication/connection
    // limit: wait for a fresh main offer. Stale sockets cannot reach here.
    if (!this.negotiated || [4404, 4409, 4008, 4403, 4001].includes(code)) return
    group.failures++
    if (group.failures === 3) this.hooks.paused(group.key)
    const delay =
      group.failures >= 3 || code === 4029 ? RETRY_LATER : this.hooks.retryDelay(group.failures - 1)
    group.retry = time().after(delay, () => {
      group.retry = null
      this.start(group)
    })
  }

  private start(group: Group) {
    if (
      !this.negotiated ||
      !this.main ||
      !this.tab ||
      !this.base ||
      this.groups.get(group.key) !== group ||
      group.retry
    )
      return
    if (group.socket) return this.ready(group)
    const url = this.base + group.key
    const tab = this.tab
    let socket: WebSocket
    try {
      socket = this.main.open(url, this.protocol)
      socket.binaryType = 'arraybuffer'
    } catch {
      this.lost(group, 1006)
      return
    }
    group.socket = socket
    let authenticated = false
    this.wait(group, socket, HELLO_WAIT)
    socket.onopen = () => {
      if (group.socket !== socket) return
      try {
        if (!this.negotiated || this.tab !== tab || socket.url !== url)
          return this.lost(group, 4404)
        authenticated = this.hooks.authenticate(socket, tab)
        if (!authenticated) this.lost(group, 4404)
      } catch {
        this.lost(group, 1006)
      }
    }
    socket.onerror = () => {
      if (group.socket === socket) socket.close()
    }
    socket.onclose = e => {
      if (group.socket === socket) this.lost(group, e.code)
    }
    socket.onmessage = e => {
      if (group.socket !== socket || !authenticated) return
      try {
        if (this.receive(group, socket, readSocket(socket, e.data))) return
      } catch {
        // A failed delivery cannot be treated as a completed replay.
        this.hooks.resync([...group.assigned])
      }
      this.lost(group, 1006)
    }
  }

  private receive(group: Group, socket: WebSocket, raw: unknown) {
    if (!isRecord(raw)) return false
    this.wait(group, socket, SILENCE)
    if (raw.type === 'trust_low') {
      this.hooks.trustLow()
      return true
    }
    if (raw.type === 'error') {
      this.lost(group, 4029)
      return true
    }
    if (
      group.restart.accept(raw, () => {
        if (group.socket !== socket) return
        this.fallback(group)
        group.clear()
        this.start(group)
      })
    )
      return true
    if (group.position === null) {
      const hello = groupHello.parse(raw)
      if (!hello.ok || hello.value.group !== group.key) return false
      if (group.awaitingMembers) {
        group.awaitingMembers = false
        for (const server of hello.value.servers) {
          if (this.assignedCount() >= SERVER_LIMIT) break
          if (![...this.groups.values()].some(g => g.assigned.has(server)))
            group.assigned.add(server)
        }
      }
      for (const s of hello.value.servers) group.registered.add(s)
      if (!hello.value.servers.some(s => group.assigned.has(s))) {
        this.lost(group, 4404)
        return true
      }
      group.advance(hello.value.from)
      group.failures = 0
      this.ready(group)
      return true
    }
    if (raw.type === 'ping') {
      const read = ping.parse(raw)
      if (!read.ok) return false
      group.advance(read.value.at)
      return true
    }
    if (raw.type === 'placement_changed') {
      const read = placement.parse(raw)
      if (!read.ok) return false
      const { server, realtime, group: key, from } = read.value
      if (key === group.key && !server && realtime === 'shared') {
        this.remove(group)
        this.hooks.resync([...group.assigned])
        return true
      }
      if (
        !server ||
        !from ||
        realtime !== 'own' ||
        key !== group.key ||
        group.registered.size >= SERVER_LIMIT
      )
        return false
      group.registered.add(server)
      group.advance(from)
      this.ready(group)
      return true
    }
    if (raw.type === 'resync') {
      const read = resync.parse(raw)
      const affected = read.ok
        ? read.value.servers.filter(s => group.assigned.has(s))
        : [...group.assigned]
      if (affected.length) this.hooks.resync(affected)
      return true
    }
    const entry = readEntry(raw)
    if (!entry || entry.at.stream !== 'g:' + group.key) return false
    const server = entry.event.server
    if (group.assigned.has(server) && group.registered.has(server)) {
      this.events.apply(entry)
      group.advance(entry.at.id)
    }
    return true
  }
}
