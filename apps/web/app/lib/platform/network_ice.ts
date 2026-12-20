import type { RelayTicket } from '../api/gen'
import type { Cancel, Time } from '../clock'
import { invoke, listen, type Invoke } from './desktop'
import { proxyTag, type ProxyTag } from './network'
import { time } from './time'

type Reply = { kind: 'direct' } | { kind: 'ticket' } | { kind: 'relay'; servers: RTCIceServer[] }
type Slot = {
  owner: ProxyTag
  servers: (RTCIceServer & { urls: string })[]
  stream?: number
  result?: Reply
  working?: Promise<void>
  cancel?: Cancel
}

const allowed = new WeakMap<RTCIceServer[], (relay: boolean) => boolean>()
export const approved = (config: RTCConfiguration) =>
  !!config.iceServers &&
  allowed.get(config.iceServers)?.(config.iceTransportPolicy === 'relay') === true

// Native decisions are asynchronous. A missing, pending or refused decision
// always yields no candidates, including during cold start and account changes.
export class ShellIce {
  private slots = new Map<string, Slot>()
  private listening?: Promise<() => void>
  private changing?: Promise<() => void>
  private changed = () => {}

  constructor(
    private origin: string,
    private account: () => string,
    private ticket: () => Promise<RelayTicket>,
    private call: Invoke = invoke,
    private clock: Time = time(),
    private events: typeof listen = listen
  ) {}

  start(changed: () => void) {
    this.changed = changed
    if (this.listening) return
    this.listening = this.events('tunnel_renew', raw => {
      const request = raw as { owner?: ProxyTag; host?: string; port?: number }
      const at = new URL(this.origin)
      if (
        request?.host !== at.hostname ||
        request.port !== Number(at.port || (at.protocol === 'https:' ? '443' : '80'))
      )
        return
      for (const slot of this.slots.values()) {
        if (
          slot.owner.kind === request.owner?.kind &&
          slot.owner.id === request.owner.id &&
          slot.stream !== undefined
        )
          void this.load(slot)
      }
    }).catch(() => () => {})
    this.changing = this.events('proxy_state', raw => {
      if ((raw as { kind?: string })?.kind === 'changed') {
        this.clear()
        this.changed()
      }
    }).catch(() => () => {})
  }

  clear() {
    for (const slot of this.slots.values()) slot.cancel?.()
    this.slots.clear()
  }

  stop() {
    this.clear()
    this.changed = () => {}
    void this.listening?.then(off => off())
    void this.changing?.then(off => off())
    this.listening = this.changing = undefined
  }

  private slot(config: RTCConfiguration, builtin?: string, local?: string) {
    const owner = proxyTag(this.account(), local)
    const servers = (config.iceServers ?? []).flatMap(server =>
      [server.urls].flat().map(urls => ({ ...server, urls }))
    )
    const at = builtin ? servers.findIndex(s => s.urls === builtin) : -1
    const key = JSON.stringify([owner, servers, at])
    const prior = this.slots.get(key)
    if (prior) return prior
    if (this.slots.size >= 128) return null
    const slot: Slot = { owner, servers, stream: at >= 0 ? at : undefined }
    this.slots.set(key, slot)
    void this.load(slot)
    return slot
  }

  private active(slot: Slot) {
    return Array.from(this.slots.values()).includes(slot)
  }

  private load(slot: Slot) {
    if (slot.working) return slot.working
    slot.cancel?.()
    slot.working = this.fetch(slot).finally(() => {
      slot.working = undefined
      if (this.active(slot)) this.changed()
    })
    return slot.working
  }

  private async fetch(slot: Slot) {
    const args = {
      owner: slot.owner,
      origin: this.origin,
      servers: slot.servers,
      stream: slot.stream,
    }
    let refresh = 8 * 60_000
    try {
      let result = await this.call<Reply>('network_ice', args)
      if (!this.active(slot)) return
      if (result.kind === 'ticket' && slot.stream !== undefined) {
        try {
          const ticket = await this.ticket()
          if (!this.active(slot)) return
          const ttl = ticket.expires_at * 1000 - this.clock.now()
          if (ttl <= 0) throw new Error('Expired relay ticket')
          refresh = ttl * 0.8
          result = await this.call<Reply>('network_ice', { ...args, ticket })
        } catch {
          // Older or mixed-version clusters can still supply TCP or TLS relays.
          if (!this.active(slot)) return
          result = await this.call<Reply>('network_ice', { ...args, stream: undefined })
          refresh = 60_000
        }
      }
      if (!this.active(slot)) return
      if (
        result.kind === 'relay' &&
        (!result.servers.length ||
          result.servers.some(
            s =>
              typeof s.urls !== 'string' ||
              !/^turn:127\.0\.0\.1:[1-9]\d{0,4}\?transport=tcp$/.test(s.urls)
          ))
      )
        throw new Error('Invalid tunnel')
      slot.result = result
    } catch {
      slot.result = undefined
      refresh = 60_000
    }
    if (this.active(slot) && slot.result?.kind !== 'direct')
      slot.cancel = this.clock.after(Math.max(1000, refresh), () => void this.load(slot))
  }

  async prepare(config: RTCConfiguration, builtin?: string, local?: string) {
    await this.slot(config, builtin, local)?.working
  }

  route(config: RTCConfiguration, builtin?: string, local?: string): RTCConfiguration | null {
    const slot = this.slot(config, builtin, local)
    const result = slot?.result
    if (!slot || !result || result.kind === 'ticket') return null
    const iceServers = result.kind === 'direct' ? (config.iceServers ?? []) : result.servers
    const addresses = JSON.stringify(iceServers.map(s => s.urls))
    allowed.set(
      iceServers,
      relay =>
        (result.kind === 'direct' || relay) &&
        this.active(slot) &&
        slot.result?.kind === result.kind &&
        addresses === JSON.stringify(iceServers.map(s => s.urls))
    )
    return result.kind === 'direct'
      ? { ...config, iceServers }
      : { ...config, iceServers, iceTransportPolicy: 'relay' }
  }
}
