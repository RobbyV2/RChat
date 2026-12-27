'use client'

import { useEffect, useRef, useState } from 'react'
import { useAccount } from '../../lib/client/react'
import { remoteUsername } from '../../lib/remote/servers'
import { readTyping, sendRemote, watchRemote, watchRemotePresence } from '../../lib/remote/stream'
import { useStore } from '../../lib/store'
import { IDLE, nextTyping, TYPING_TTL_MS } from '../../lib/typing'
import { Note } from '../ui'

function useTypingEnabled() {
  return useStore(s => s.typingOn && s.settings.typing !== false)
}

// Never put a holder's numeric channel in the local typing table. Thread
// indicators would also need the root's independent visibility check.
export function useRemoteTyping(host: string, channel: number, thread: number | null) {
  const account = useAccount()
  const enabled = useTypingEnabled()
  const online = useStore(s => !!s.me && !s.me.appear_offline)
  const current = useRef(IDLE)
  return (active: boolean) => {
    if (thread !== null || !enabled || !online) return
    const { next, send } = nextTyping(current.current, 'c' + channel, active, account.time.now())
    current.current = next
    for (const msg of send) {
      try {
        sendRemote(account, host, channel, msg)
      } catch {
        // A dropped typing indicator expires on its own. Never queue it across reconnects.
        current.current = IDLE
      }
    }
  }
}

export function RemoteTyping({ host, channel }: { host: string; channel: number }) {
  const enabled = useTypingEnabled()
  const roster = useStore(s => s.settings.member_lists !== false)
  return (
    <>
      {roster && <Online key={host + '/' + channel} host={host} channel={channel} />}
      {enabled && <Indicators host={host} channel={channel} />}
    </>
  )
}

function Online({ host, channel }: { host: string; channel: number }) {
  const account = useAccount()
  const [count, setCount] = useState<number | null>(null)
  useEffect(
    () => watchRemotePresence(account, host, channel, undefined, setCount),
    [account, host, channel]
  )
  return count === null ? null : <Note>{count} online in this server</Note>
}

// Pull the authoritative member list after a presence change. A refresh
// can replace the list, so group network bursts and defer hidden tabs.
export function useRemoteRoster(
  host: string,
  server: string,
  channel: number | undefined,
  refresh: () => void
) {
  const account = useAccount()
  const allowed = useStore(s => s.settings.member_lists !== false)
  useEffect(() => {
    if (!allowed || channel === undefined) return
    const session = account.lifetime.sessionMark()
    let pending: (() => void) | undefined
    const schedule = () => {
      if (session.aborted || document.visibilityState !== 'visible') return
      pending ??= account.time.after(750, () => {
        pending = undefined
        if (!session.aborted && document.visibilityState === 'visible') refresh()
      })
    }
    const stop = watchRemotePresence(account, host, channel, server, schedule)
    document.addEventListener('visibilitychange', schedule)
    return () => {
      stop()
      pending?.()
      document.removeEventListener('visibilitychange', schedule)
    }
  }, [account, allowed, host, server, channel, refresh])
}

function Indicators({ host, channel }: { host: string; channel: number }) {
  const account = useAccount()
  const [typing, setTyping] = useState(false)
  useEffect(() => {
    const expires = new Map<string, () => void>()
    const stop = watchRemote(account, host, channel, raw => {
      const ev = readTyping(raw, channel)
      if (!ev) return
      if (ev.type === 'resync') {
        for (const cancel of expires.values()) cancel()
        expires.clear()
        setTyping(false)
        return
      }
      const name = remoteUsername(ev.username, host)
      const state = account.store.getState()
      if (state.blocked[name] || state.blocked[ev.username]) return
      expires.get(name)?.()
      expires.delete(name)
      if (ev.until > 0 && expires.size < 100)
        expires.set(
          name,
          account.time.after(TYPING_TTL_MS, () => {
            expires.delete(name)
            setTyping(expires.size > 0)
          })
        )
      setTyping(expires.size > 0)
    })
    return () => {
      stop()
      for (const cancel of expires.values()) cancel()
    }
  }, [account, host, channel])
  return typing ? <Note>Someone is typing…</Note> : null
}
