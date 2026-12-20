import { noCandidates, requireIce, routeIce, webProxy } from './net/browser'
import { ask, sendTo } from './asks'
import type { Cancel } from './clock'
import { sessionStore, type InstanceConnection } from './instances'
import type { IceServers, InstanceIce } from './types'
import { time } from './platform/time'
import { defineSetting } from './settings'
import { bool, jsonOr, lit, obj, orElse } from './schema'
import { ops } from './api/gen'
import { inShell } from './platform/desktop'
import { ShellIce } from './platform/network_ice'

// The only source of ICE servers. Without it, PeerJS uses its own public STUN and TURN servers,
// so every Peer and RTCPeerConnection gets its config from its owner. The instance supplies the
// servers: STUN from the discovery `ice` list, and TURN credentials from /api/p2p/ice for
// signed-in users, refreshed at 80% of their lifetime.

export interface IceSource {
  shell?: ShellIce
  origin?: () => string
  info: () => InstanceIce | null | undefined
  fetch: () => Promise<IceServers>
  now: () => number
}

export interface Timers {
  set: (fn: () => void, ms: number) => unknown
  clear: (handle: unknown) => void
}

const realTimers: Timers = {
  set: (fn, ms) => time().after(ms, fn),
  clear: handle => (handle as Cancel)(),
}

const REFRESH_SHARE = 0.8
export const RETRY_MS = 60_000
const SCHEMES = /^(stun|stuns|turn|turns):[^\s]+$/

const urlsOf = (urls: unknown): string[] =>
  (Array.isArray(urls) ? urls : [urls]).filter(
    (u): u is string => typeof u === 'string' && SCHEMES.test(u)
  )

export const cleanServers = (list: unknown): RTCIceServer[] =>
  (Array.isArray(list) ? list : []).flatMap(entry => {
    if (typeof entry !== 'object' || entry === null) return []
    const { urls, username, credential } = entry as Record<string, unknown>
    const clean = urlsOf(urls)
    if (clean.length === 0) return []
    const server: RTCIceServer = { urls: clean }
    if (typeof username === 'string') server.username = username
    if (typeof credential === 'string') server.credential = credential
    return [server]
  })

const stunOf = (info: InstanceIce | null | undefined): RTCIceServer[] => {
  const urls = urlsOf(info?.stun ?? []).filter(u => u.startsWith('stun'))
  return urls.length ? [{ urls }] : []
}

const copy = (s: RTCIceServer): RTCIceServer => ({
  ...s,
  urls: Array.isArray(s.urls) ? [...s.urls] : s.urls,
})

export class IceCache {
  private builtin?: string
  private list: RTCIceServer[] = []
  private expires = 0
  private signedIn = false
  private helpers = true
  private relay = false
  // The user has TURN relays of their own (see relays.ts), so relay only can work without one
  // from the instance.
  private ownTurn = false
  private timer: unknown = null
  private gen = 0
  private listeners = new Set<() => void>()
  policy: RTCIceTransportPolicy | null = null

  constructor(
    private src: IceSource,
    private timers: Timers = realTimers
  ) {}

  servers(): RTCIceServer[] {
    return this.helpers ? this.list.map(copy) : []
  }

  // The instance's servers whether or not helpers are on.
  instanceServers(): RTCIceServer[] {
    return this.list.map(copy)
  }

  instanceTurn() {
    return this.src.info()?.turn === true
  }

  relayWanted() {
    return this.relay
  }

  setOwnTurn(on: boolean) {
    if (this.ownTurn === on) return
    this.ownTurn = on
    this.emit()
  }

  origin() {
    return this.src.origin?.()
  }

  native() {
    return !!this.src.shell
  }

  route(config: RTCConfiguration, local?: string) {
    if (this.src.shell) return this.src.shell.route(config, this.builtin, local)
    return routeIce(config, this.origin())
  }

  prepare(config: RTCConfiguration, local?: string) {
    return this.src.shell?.prepare(config, this.builtin, local)
  }

  config(): RTCConfiguration {
    const config: RTCConfiguration = { iceServers: this.servers() }
    const policy = this.policy ?? (this.relayActive() ? 'relay' : null)
    if (policy) config.iceTransportPolicy = policy
    return this.route(config) ?? noCandidates()
  }

  helpersOn() {
    return this.helpers
  }

  setHelpers(on: boolean) {
    if (this.helpers === on) return
    this.helpers = on
    this.emit()
  }

  setRelay(on: boolean) {
    if (this.relay === on) return
    this.relay = on
    this.emit()
  }

  // Relay only is in force: the user asked for it, helpers are on and the instance or the user
  // has a TURN relay. Then connections use relayed candidates only, even before the credentials
  // arrive, so they fail rather than show the user's IP address.
  relayActive() {
    return (
      (!this.src.shell && webProxy.read()) ||
      relayOnly(this.src.info(), this.helpers, this.relay, this.ownTurn)
    )
  }

  setSignedIn(on: boolean) {
    this.src.shell?.clear()
    this.src.shell?.start(() => this.emit())
    this.signedIn = on
    return this.refresh()
  }

  onChange(fn: () => void) {
    this.listeners.add(fn)
    return () => void this.listeners.delete(fn)
  }

  private emit() {
    for (const fn of this.listeners) fn()
  }

  private cancel() {
    if (this.timer !== null) this.timers.clear(this.timer)
    this.timer = null
  }

  private schedule(ms: number) {
    this.cancel()
    this.timer = this.timers.set(
      () => {
        this.timer = null
        void this.refresh()
      },
      Math.max(1_000, Math.min(ms, 2 ** 31 - 1))
    )
  }

  async refresh(): Promise<RTCConfiguration> {
    const gen = ++this.gen
    this.cancel()
    const info = this.src.info()
    let next = stunOf(info)
    if (info?.turn && this.signedIn) {
      try {
        const res = await this.src.fetch()
        if (gen !== this.gen) return this.config()
        next = cleanServers(res.ice_servers)
        // The first TURN entry is the instance's own relay when advertised.
        // The TLS URL shares its credentials. Operators' other relays do not.
        const built = next.find(s => [s.urls].flat().some(url => url.startsWith('turn:')))
        if (info.relay && info.turns?.length && built) {
          built.urls = [
            ...new Set([
              ...[built.urls].flat(),
              ...urlsOf(info.turns).filter(url => url.startsWith('turns:')),
            ]),
          ]
        }
        this.expires = res.expires_at * 1000
        const ttl = this.expires - this.src.now()
        this.schedule(ttl > 0 ? ttl * REFRESH_SHARE : RETRY_MS)
      } catch {
        if (gen !== this.gen) return this.config()
        if (this.expires > this.src.now()) next = this.list
        this.schedule(RETRY_MS)
      }
    } else this.expires = 0
    this.builtin =
      info?.stream && this.signedIn
        ? next
            .flatMap(s => (s.username && s.credential ? [s.urls].flat() : []))
            .find(url => url.startsWith('turn:') && url.endsWith('?transport=udp'))
        : undefined
    if (this.src.shell && JSON.stringify(this.list) !== JSON.stringify(next)) this.src.shell.clear()
    this.list = next
    if (this.src.shell) {
      await this.prepare({ iceServers: this.servers() })
      if (gen !== this.gen) return this.config()
    }
    this.emit()
    return this.config()
  }

  stop() {
    this.src.shell?.stop()
    this.builtin = undefined
    this.gen++
    this.cancel()
    this.signedIn = false
    this.list = []
    this.expires = 0
  }

  dispose() {
    this.stop()
    this.listeners.clear()
  }
}

export const relayOnly = (
  info: InstanceIce | null | undefined,
  helpers: boolean,
  relay: boolean,
  ownTurn = false
) => relay && helpers && (info?.turn === true || ownTurn)

// Stored per account: { v: 1, on, relay }. Anything unreadable means helpers on, relay only off.
export const iceKey = (username: string | null) => `rchat_ice:${username ?? 'guest'}`

export interface IcePrefs {
  on: boolean
  relay: boolean
}

const NO_ICE_PREFS: IcePrefs = { on: true, relay: false }
const icePrefs = obj({ v: lit(1), on: orElse(bool, true), relay: orElse(bool, false) })

export const parseIce = (raw: string | null): IcePrefs => {
  const read = jsonOr(raw, icePrefs, null)
  return read ? { on: read.on, relay: read.relay } : NO_ICE_PREFS
}

export const parseHelpers = (raw: string | null): boolean => parseIce(raw).on

export const iceValue = ({ on, relay }: IcePrefs) => JSON.stringify({ v: 1, on, relay })

export const iceSetting = defineSetting<IcePrefs, [string | null]>({
  scope: 'account',
  key: iceKey,
  decode: parseIce,
  encode: iceValue,
})

export const helpersValue = (on: boolean) => iceValue({ on, relay: false })

// Test hook: `?ice=relay` forces relayed candidates for this tab, to check the relay path.
const forcedPolicy = (): RTCIceTransportPolicy | null => {
  if (typeof window === 'undefined') return null
  try {
    const flag = new URLSearchParams(window.location.search).get('ice')
    if (flag === 'relay' || flag === 'all') sessionStore.setItem('rchat_ice_policy', flag)
    return sessionStore.getItem('rchat_ice_policy') === 'relay' ? 'relay' : null
  } catch {
    return null
  }
}

export function createIceCache(
  conn: InstanceConnection,
  account: () => string = () => `~guest@${conn.host}`
) {
  const cache = new IceCache({
    shell: inShell()
      ? new ShellIce(conn.origin, account, () => sendTo(conn, ask.call(ops.relay_ticket, {})))
      : undefined,
    origin: () => conn.origin,
    info: () => conn.info?.ice,
    fetch: () => sendTo(conn, ask.call(ops.ice, {})),
    now: () => time().now(),
  })
  cache.policy = forcedPolicy()
  return cache
}

// What the instance offers, for the settings line.
export const iceOffer = (info: InstanceIce | null | undefined): string[] => {
  if (!info) return []
  const out: string[] = []
  const publicStun = info.stun.length - (info.relay ? 1 : 0)
  if (publicStun > 0)
    out.push(`Public STUN (${publicStun} ${publicStun === 1 ? 'server' : 'servers'})`)
  if (info.relay) out.push('Instance relay')
  else if (info.turn) out.push('Relay servers')
  return out
}

// Whether a TURN relay hands out relayed candidates with these settings: the check before a
// manual relay is used for an upload or a call.
export const probeRelay = (
  server: RTCIceServer,
  timeoutMs = 8000,
  config?: RTCConfiguration
): Promise<boolean> => {
  if (typeof RTCPeerConnection === 'undefined') return Promise.resolve(false)
  return new Promise(resolve => {
    let pc: RTCPeerConnection
    try {
      pc = new RTCPeerConnection(
        requireIce({ iceServers: config?.iceServers ?? [server], iceTransportPolicy: 'relay' })
      )
    } catch {
      resolve(false)
      return
    }
    let done = false
    const finish = (ok: boolean) => {
      if (done) return
      done = true
      timer?.()
      pc.close()
      resolve(ok)
    }
    const timer = time().after(timeoutMs, () => finish(false))
    pc.onicecandidate = e => {
      if (e.candidate === null) finish(false)
      else if (e.candidate.type === 'relay' || / typ relay/.test(e.candidate.candidate))
        finish(true)
    }
    pc.createDataChannel('probe')
    pc.createOffer()
      .then(offer => pc.setLocalDescription(offer))
      .catch(() => finish(false))
  })
}

// Whether this browser offers contacts any address to reach it at with these servers. A privacy
// setting or extension (uBlock Origin's WebRTC setting on Firefox for Android, a browser's WebRTC
// IP policy) can hide every one; then only contacts that offer one can connect.
export const probeAddress = (
  config: RTCConfiguration,
  timeoutMs = 5000,
  make: (c: RTCConfiguration) => RTCPeerConnection = c => new RTCPeerConnection(c)
): Promise<'shown' | 'hidden' | 'unknown'> => {
  let pc: RTCPeerConnection
  try {
    pc = make(requireIce(config))
  } catch {
    return Promise.resolve('unknown')
  }
  return new Promise(resolve => {
    let done = false
    const finish = (seen: 'shown' | 'hidden' | 'unknown') => {
      if (done) return
      done = true
      timer?.()
      pc.close()
      resolve(seen)
    }
    const timer = time().after(timeoutMs, () => finish('hidden'))
    pc.onicecandidate = e => {
      if (e.candidate === null) finish('hidden')
      else if (e.candidate.candidate) finish('shown')
    }
    pc.createDataChannel('probe')
    pc.createOffer()
      .then(offer => pc.setLocalDescription(offer))
      .catch(() => finish('unknown'))
  })
}

// The one peer connection of a call through the instance's media server: the instance ICE
// config, with what the call's frame transforms need.
export const openSfuPeer = (
  ice: IceCache,
  extra: RTCConfiguration = {},
  selected?: RTCConfiguration
) => new RTCPeerConnection(requireIce({ ...extra, ...(selected ?? ice.config()) }, ice.origin()))
