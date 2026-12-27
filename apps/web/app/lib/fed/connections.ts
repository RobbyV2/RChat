import { BACKGROUND } from '../api'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import type { Cancel, Time } from '../clock'
import { constant, type Live } from '../place/live'
import { isHomeHost, isHost, normalizeHost, parseQualified } from '../qualified'
import { statusCache, type HostStatus, type OutboxEvent } from './status'

// Only a host goes to this account's instance, never a recipient or an invite credential.
export function remoteHosts(addresses: string[], home: string) {
  const hosts = new Set<string>()
  for (const address of addresses) {
    const { host } = parseQualified(address)
    if (host && !isHomeHost(host, home)) hosts.add(host)
  }
  return [...hosts]
}

interface Watch {
  listeners: Set<() => void>
  stop?: Cancel
}

type Lookup = (host: string, signal: AbortSignal) => Promise<HostStatus>

// One lookup and expiry timer per visible host, even in a long conversation. A failed
// lookup (including an older instance without the endpoint) says nothing about the peer.
export function watchConnections(clock: Time, session: AbortSignal, lookup: Lookup) {
  const cache = statusCache()
  const active = new Map<string, Watch>()
  const read = (host: string) => cache.get(host, clock.now()) ?? null

  function check(host: string, watch: Watch) {
    watch.stop?.()
    const left = cache.remaining(host, clock.now())
    if (left > 0) {
      watch.stop = clock.after(left, () => check(host, watch))
      return
    }
    const request = new AbortController()
    watch.stop = () => request.abort()
    const done = (status: HostStatus | null) => {
      if (request.signal.aborted) return
      cache.put(
        status?.host === host ? status : { host, name: null, reachable: null, services: {} },
        clock.now()
      )
      check(host, watch)
      for (const changed of watch.listeners) changed()
    }
    void lookup(host, request.signal).then(done, () => done(null))
  }

  session.addEventListener(
    'abort',
    () => {
      cache.clear()
      for (const watch of active.values()) {
        watch.stop?.()
        for (const changed of watch.listeners) changed()
      }
      active.clear()
    },
    { once: true }
  )

  return {
    host(host: string): Live<HostStatus | null> {
      return {
        get: () => read(host),
        subscribe(changed) {
          if (session.aborted) return () => {}
          const watch: Watch = active.get(host) ?? { listeners: new Set() }
          watch.listeners.add(changed)
          if (!active.has(host)) {
            active.set(host, watch)
            check(host, watch)
          }
          return () => {
            watch.listeners.delete(changed)
            if (!watch.listeners.size) {
              watch.stop?.()
              active.delete(host)
            }
          }
        },
      }
    },
    outbox(event: OutboxEvent) {
      cache.outbox(event, clock.now())
      const watch = active.get(event.host)
      if (!watch) return
      check(event.host, watch)
      for (const changed of watch.listeners) changed()
    },
  }
}

const sessions = new WeakMap<AbortSignal, ReturnType<typeof watchConnections>>()

export function connections(account: AccountSession) {
  const mark = account.lifetime.sessionMark()
  let book = sessions.get(mark)
  if (!book) {
    book = watchConnections(account.time, mark, (host, signal) =>
      sendTo(account, ask.call(ops.fed_status, { path: { host }, signal, headers: BACKGROUND }))
    )
    sessions.set(mark, book)
  }
  return book
}

export const hostConnection = (account: AccountSession, host: string | null, home: string) =>
  host && isHost(host) && !isHomeHost(host, home) && !isHomeHost(host, account.conn.host)
    ? connections(account).host(normalizeHost(host))
    : constant(null)
