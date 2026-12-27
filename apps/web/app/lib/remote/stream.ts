// Each socket belongs to one account. Never feed the embedded frame to local
// message, presence or voice handlers, even if the numeric channel ids match.
import type { Scheduler, Cancel } from '../clock'
import { decode } from '../api/gen'

interface Transport {
  sendRemote(host: string, channel: number, msg: Record<string, unknown>): boolean
}

interface Owner {
  conn: { ws: Transport }
  lifetime: { sessionMark(): AbortSignal }
  time: Pick<Scheduler, 'every'>
}

type Listener = (event: unknown) => void
type Link = {
  host: string
  channel: number
  signal: AbortSignal
  listeners: Set<Listener>
  close: Cancel
}

const streams = new WeakMap<Transport, Map<string, Link>>()
const key = (host: string, channel: number) => host + '/' + channel

export function watchRemote(
  owner: Owner,
  host: string,
  channel: number,
  onEvent: Listener
): Cancel {
  const socket = owner.conn.ws
  const signal = owner.lifetime.sessionMark()
  if (signal.aborted) return () => {}
  const map = streams.get(socket) ?? new Map<string, Link>()
  streams.set(socket, map)
  const name = key(host, channel)
  const previous = map.get(name)
  if (previous && previous.signal !== signal) previous.close()
  let link = map.get(name)
  if (!link) {
    const beat = owner.time.every(30_000, () => socket.sendRemote(host, channel, { type: 'keep' }))
    const close = () => {
      if (!link || map.get(name) !== link) return
      beat()
      map.delete(name)
      link.listeners.clear()
      signal.removeEventListener('abort', close)
      socket.sendRemote(host, channel, { type: 'close' })
    }
    link = { host, channel, signal, listeners: new Set(), close }
    map.set(name, link)
    signal.addEventListener('abort', close, { once: true })
    socket.sendRemote(host, channel, { type: 'subscribe' })
  }
  const listener: Listener = ev => onEvent(ev)
  link.listeners.add(listener)
  return () => {
    if (link.listeners.delete(listener) && !link.listeners.size) link.close()
  }
}

export function sendRemote(
  owner: Owner,
  host: string,
  channel: number,
  msg: Record<string, unknown>
) {
  const ws = owner.conn.ws
  const link = streams.get(ws)?.get(key(host, channel))
  if (!link || link.signal !== owner.lifetime.sessionMark() || !ws.sendRemote(host, channel, msg))
    throw new Error('The remote connection is closed.')
}

// A listener can close a view or end the session synchronously. Don't
// deliver the rest of that snapshot to readers that have since left.
function notify(link: Link, event: unknown) {
  for (const listener of [...link.listeners]) {
    if (link.listeners.has(listener)) listener(event)
  }
}

export function reopenRemote(socket: Transport) {
  const map = streams.get(socket)
  if (!map) return
  for (const link of [...map.values()]) {
    if (!link.listeners.size) continue
    socket.sendRemote(link.host, link.channel, { type: 'subscribe' })
    notify(link, { type: 'resync' })
  }
}

export function remoteEvent(socket: Transport, host: string, channel: number, ev: unknown) {
  const map = streams.get(socket)
  if (!map) return
  if (!channel && (!ev || typeof ev !== 'object' || !('type' in ev) || ev.type !== 'resync')) return
  for (const link of [...map.values()]) {
    if (link.host !== host || (channel && link.channel !== channel)) continue
    notify(link, ev)
  }
}

export function readTyping(raw: unknown, channel: number) {
  const event = decode.WsEvent.parse(raw)
  if (!event.ok) return null
  const ev = event.value
  if (ev.type === 'resync') return ev
  if (
    ev.type !== 'typing' ||
    ev.channel_id !== channel ||
    ev.dm_id != null ||
    ev.scope !== 'c' + channel
  )
    return null
  return ev
}

// The holder sends an aggregate or a refresh hint. Names stay in its
// permission-checked member API. Empty counts and gaps clear stale badges.
export function watchRemotePresence(
  owner: Owner & { time: Pick<Scheduler, 'after' | 'every'> },
  host: string,
  channel: number,
  server: string | undefined,
  onChange: (total: number | null) => void
): Cancel {
  const session = owner.lifetime.sessionMark()
  let expires: Cancel | undefined
  const clear = () => {
    expires?.()
    expires = undefined
    if (!session.aborted) onChange(null)
  }
  const stop = watchRemote(owner, host, channel, raw => {
    if (!raw || typeof raw !== 'object' || !('type' in raw)) return
    if (raw.type === 'resync') return clear()
    if (
      raw.type !== 'presence' ||
      Object.keys(raw).length !== 4 ||
      !('channel_id' in raw) ||
      raw.channel_id !== channel ||
      !('server' in raw) ||
      typeof raw.server !== 'string' ||
      !raw.server ||
      (server !== undefined && raw.server !== server) ||
      !('online_count' in raw)
    )
      return
    const count = raw.online_count
    if (count === null) return clear()
    if (typeof count !== 'number' || !Number.isSafeInteger(count) || count < 0 || count > 256)
      return
    expires?.()
    expires = owner.time.after(70_000, clear)
    onChange(count)
  })
  const close = () => {
    expires?.()
    stop()
    session.removeEventListener('abort', close)
  }
  session.addEventListener('abort', close, { once: true })
  return close
}
