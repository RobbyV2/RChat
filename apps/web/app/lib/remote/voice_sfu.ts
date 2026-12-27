import { isRecord, randomHex } from '../bytes'
import type { AccountSession } from '../client/session'
import type { Cancel } from '../clock'
import { openSfuPeer } from '../ice'
import { limitsFor } from '../p2p/user_limits'
import type { RtcPayload } from '../realtime_types'
import type { RtcTarget, SfuPlan } from '../rtc'
import { jsonObject, jsonOr } from '../schema'
import { SfuClient, sfuLink, type SfuEvents, type SocketLike } from '../sfu/client'
import type { P2pFrameKeys } from '../sfu/p2p_keys'
import type { Place } from './servers'

// Keep both the member socket frame and the signed relay envelope under
// 64 KiB. A negotiation that outgrows the stream stays on the mesh.
const CONTROL_MAX = 60 * 1024

// The browser is already configured for relay ICE. Also check trickled and
// in-SDP candidates before putting them on an instance link. Older browsers
// can include the device address in a relay candidate's related address.
export function relaySignal(payload: RtcPayload): boolean {
  const safe = (line: string) =>
    /^(?:a=)?candidate:\S+ \d+ \S+ \d+ \S+ \d+ typ relay(?: |$)/i.test(line) &&
    !/\braddr\s+(?!0\.0\.0\.0(?: |$)|::(?: |$))/i.test(line) &&
    !/[\n\r]/.test(line)
  const candidate = payload.candidate?.candidate
  if (candidate && !safe(candidate)) return false
  if (!payload.description?.sdp) return true
  const lines = payload.description.sdp.split(/\r\n|[\r\n]/).map(line => line.trim())
  // The default connection and RTCP addresses can repeat a candidate.
  // Only placeholders and addresses of actual TURN candidates are safe.
  const addresses = new Set(['0.0.0.0', '127.0.0.1', '::', '::1'])
  for (const line of lines) {
    if (!/^(?:a=)?candidate:/i.test(line)) continue
    if (!safe(line)) return false
    addresses.add(line.split(' ')[4])
  }
  for (const line of lines) {
    if (!/^(?:o=|c=|a=rtcp:)/i.test(line)) continue
    const ip = /\bIN\s+IP[46]\s+(\S+)/i.exec(line)
    if (ip && !addresses.has(ip[1])) return false
  }
  return true
}

type Send = (frame: Record<string, unknown>) => void

// SfuClient speaks the ordinary hosted protocol. Only media controls can
// cross the relay. The holder binds the target to its own verified seat.
function control(text: string, channel: number, relay: boolean): Record<string, unknown> {
  const raw = jsonOr(text, jsonObject, null)
  if (!raw) throw new Error('Invalid media control')
  const { type, sdp } = raw
  if (type === 'leave') return { type }
  if (type === 'layers' && raw.rest === 'off' && Array.isArray(raw.want))
    return { type, want: raw.want }
  if (
    typeof sdp !== 'string' ||
    !sdp.length ||
    (relay && !relaySignal({ description: { type: type === 'answer' ? 'answer' : 'offer', sdp } }))
  )
    throw new Error('Invalid media description')
  if (
    type === 'join' &&
    isRecord(raw.target) &&
    raw.target.kind === 'voice' &&
    raw.target.channel_id === channel &&
    raw.subscriptions === true
  )
    return { type, sdp }
  if (type === 'offer' && Array.isArray(raw.bindings)) return { type, sdp, bindings: raw.bindings }
  if (type === 'answer') return { type, sdp }
  throw new Error('Unsupported media control')
}

// A port on the existing account stream. A late answer cannot reach a
// replacement link, even after a retry in the same voice channel.
class Port implements SocketLike {
  readonly id = randomHex(8)
  onopen: SocketLike['onopen'] = null
  onmessage: SocketLike['onmessage'] = null
  onclose: SocketLike['onclose'] = null
  private closed = false
  private keep: Cancel | null = null

  constructor(
    private account: AccountSession,
    private channel: number,
    private relay: boolean,
    private post: Send,
    private release: () => void
  ) {
    queueMicrotask(() => {
      if (!this.closed) this.onopen?.()
    })
  }

  private write(frame: Record<string, unknown>) {
    const msg = { type: 'voice_sfu', channel_id: this.channel, link: this.id, frame }
    if (new TextEncoder().encode(JSON.stringify(msg)).length > CONTROL_MAX)
      throw new Error('Media description is too large')
    this.post(msg)
  }

  send(text: string) {
    if (this.closed) throw new Error('The media link has closed')
    const frame = control(text, this.channel, this.relay)
    if (frame.type === 'leave') return this.close()
    this.write(frame)
    if (frame.type === 'join' && !this.closed)
      this.keep = this.account.time.every(15_000, () => {
        try {
          this.write({ type: 'keep' })
        } catch {
          this.close()
          this.onclose?.()
        }
      })
  }

  receive(frame: Record<string, unknown>) {
    if (this.closed) return
    if (frame.type === 'left') {
      this.keep?.()
      this.keep = null
    }
    this.onmessage?.({ data: JSON.stringify(frame) })
  }

  close() {
    if (this.closed) return
    this.closed = true
    this.release()
    if (this.keep) {
      this.keep()
      this.keep = null
      try {
        this.write({ type: 'leave' })
      } catch {
        // A dropped stream revokes the media seat independently.
      }
    }
  }
}

export class HolderSfu implements SfuPlan {
  private available = false
  private port: Port | null = null

  constructor(
    private account: AccountSession,
    private room: Place & { channel: number },
    private joined: () => boolean,
    private ice: () => RTCConfiguration,
    private send: Send,
    private refresh: () => void
  ) {}

  offered(target: RtcTarget) {
    return (
      this.available &&
      this.joined() &&
      target.channelId === this.room.channel &&
      this.account.store.getState().settings.sfu === true
    )
  }

  at() {
    const user = this.account.store.getState().me
    return user ? limitsFor(user.username, this.account.conn).voice.sfuAt : Infinity
  }

  e2ee() {
    // As in hostedSfu, RtcManager supplies the call's existing frame transforms.
    return 'none' as const
  }

  open(target: RtcTarget, events: SfuEvents, seal?: P2pFrameKeys) {
    if (!this.offered(target)) throw new Error('The media server is unavailable')
    const { channel } = this.room
    const selected = this.ice()
    const relay = selected.iceTransportPolicy === 'relay'
    const current = () =>
      this.offered(target) &&
      selected === this.ice() &&
      (relay || (!this.account.ice.relayWanted() && !this.account.ice.relayActive()))
    const client = new SfuClient({
      socket: () => {
        if (!current() || this.port) throw new Error('The media seat changed')
        const port: Port = new Port(this.account, channel, relay, this.send, () => {
          if (this.port === port) this.port = null
        })
        this.port = port
        return port
      },
      peer: extra => {
        if (!current()) throw new Error('The media seat changed')
        return openSfuPeer(this.account.ice, extra, selected)
      },
    })
    return sfuLink(client, { kind: 'voice', channel_id: channel }, events, seal ? { seal } : {})
  }

  heard(raw: unknown) {
    if (!isRecord(raw) || raw.type !== 'voice_sfu') return false
    if (!this.joined() || raw.channel_id !== this.room.channel || raw.server !== this.room.server)
      return true
    if (raw.ready === true && !this.available) {
      this.available = true
      this.refresh()
    } else if (this.port && raw.link === this.port.id && isRecord(raw.frame)) {
      this.port.receive(raw.frame)
    }
    return true
  }

  reset() {
    this.available = false
    const port = this.port
    port?.close()
    port?.onclose?.()
  }
}
