import { useSyncExternalStore } from 'react'
import { BACKGROUND } from '../api'
import { ask, ops, sendTo } from '../asks'
import { client } from '../client/client'
import { useAccount, useStore } from '../client/react'
import type { AccountSession } from '../client/session'
import type { Cancel } from '../clock'
import type { P2pApp } from '../p2p/app/runtime'
import { cell, type Live } from '../place/live'
import { policyOf } from '../policy'
import { accountUsername } from '../qualified'
import { int, obj, type Infer } from '../schema'
import type { RChatState } from '../store_types'
import { parseAddress } from './address'

export function canOpenLetters(state: RChatState): boolean {
  return (
    !!state.me?.username &&
    !state.guest &&
    !state.authExpired &&
    !state.signedOut &&
    !state.streamer &&
    policyOf(state)?.values.letters !== false
  )
}

// A local profile names one hosted account. Never interpret the profile name
// as a recipient list, a peer key, or a federated address.
export function localLetterRecipient(account: AccountSession, raw: string): string | null {
  const s = account.store.getState()
  const name = accountUsername(raw.trim())
  if (
    !name ||
    !canOpenLetters(s) ||
    (account.credentialTarget != null && account.credentialTarget !== s.me?.username) ||
    name === s.me?.username.toLowerCase() ||
    s.blocked[name] === true
  )
    return null
  const address = parseAddress(name, account.conn.origin)
  return address.valid && !address.p2p ? name : null
}

// An intent can precede the lazy page mount. Keep it out of history and discard
// it on navigation, an account switch or a change in access before that mount.
interface ComposeIntent {
  id: number
  recipient?: string
  consume: Cancel
}

function composeRequests(account: AccountSession, session: AbortSignal) {
  let next = 0
  const pending = cell<ComposeIntent | null>(null)
  function open(compose: boolean, recipient?: string) {
    pending.get()?.consume()
    const { store } = account
    const state = store.getState()
    const owner = state.me?.username
    const home = account.conn.origin
    state.goHome('letters')
    const current = () => {
      const s = store.getState()
      return (
        !session.aborted &&
        s.home &&
        s.lettersOpen &&
        s.me?.username === owner &&
        account.conn.origin === home &&
        (!recipient || localLetterRecipient(account, recipient) === recipient) &&
        canOpenLetters(s) &&
        client.canWritePage(account)
      )
    }
    if (!compose || !current()) return
    const consume = () => {
      if (pending.get()?.consume !== consume) return
      offStore()
      offClient()
      session.removeEventListener('abort', consume)
      pending.set(null)
    }
    const check = () => {
      if (!current()) consume()
    }
    const offStore = store.subscribe(check)
    const offClient = client.subscribe(check)
    session.addEventListener('abort', consume, { once: true })
    pending.set({ id: ++next, recipient, consume })
  }
  return { pending, open }
}

export function openLetters(account: AccountSession, compose = false, recipient?: string) {
  if (!client.canWritePage(account) || !canOpenLetters(account.store.getState())) return
  const target = recipient === undefined ? undefined : localLetterRecipient(account, recipient)
  if (target === null || (target && !compose)) return
  navigation(account).compose.open(compose, target)
}

export function letterComposeIntent(account: AccountSession): Live<ComposeIntent | null> {
  return navigation(account).compose.pending
}

const count = int({ min: 0 })
const counts = obj({ inbox: count, requests: count })
type Counts = Infer<typeof counts>

// Peer mail is local. An identity can stop, restart or change leaders while a
// read is pending, even if its slot in the account has not changed.
function watchPeer(app: P2pApp, owner: string, show: (n: number) => void) {
  let source: ReturnType<typeof app.p2p.letters> = null
  let off: Cancel | undefined
  let revision = 0
  const sync = () => {
    const s = app.useP2p.getState()
    const active = s.enabled && s.me && s.account === owner && !s.reader && !s.elsewhere
    const letters = active ? app.p2p.letters() : null
    if (source === letters) return
    source = letters
    off?.()
    off = undefined
    revision++
    show(0)
    if (!letters) return
    const update = () => {
      const at = ++revision
      void letters
        .unread()
        .catch(() => 0)
        .then(n => {
          if (at === revision) show(n)
        })
    }
    off = letters.subscribe(update)
    update()
  }
  const stop = app.useP2p.subscribe(sync)
  sync()
  return () => {
    revision++
    stop()
    off?.()
  }
}

function watchCounts(account: AccountSession, session: AbortSignal) {
  const { store, identities } = account
  const listeners = new Set<() => void>()
  let hosted: Counts | null = null
  let peers = 0
  let owner: string | undefined
  let request: AbortController | undefined
  let polling: Cancel | undefined
  let apps: readonly P2pApp[] | undefined
  let stops: Cancel[] = []
  let queued = false
  const changed = () => {
    for (const listener of listeners) listener()
  }

  // The hosted API has no live Letters event. Poll only on a visible page,
  // and combine explicit refreshes from simultaneous folder views.
  const refresh = () => {
    if (!owner || queued) return
    queued = true
    queueMicrotask(() => {
      queued = false
      if (!owner || (typeof document !== 'undefined' && document.hidden)) return
      request?.abort()
      request = new AbortController()
      const { signal } = request
      const done = (result: unknown) => {
        if (signal.aborted) return
        const parsed = counts.parse(result)
        hosted = parsed.ok ? parsed.value : null
        changed()
      }
      void sendTo(account, ask.call(ops.letters_counts, { signal, headers: BACKGROUND })).then(
        done,
        () => done(null)
      )
    })
  }
  const sync = () => {
    const s = store.getState()
    const next =
      listeners.size && !session.aborted && canOpenLetters(s) && client.canWritePage(account)
        ? s.me?.username
        : undefined
    const live = next && s.settings.p2p ? identities.list() : undefined
    if (next === owner && live === apps) return
    if (next !== owner) {
      owner = next
      request?.abort()
      polling?.()
      hosted = null
      if (owner) {
        polling = account.time.every(60_000, refresh)
        refresh()
      }
    }
    apps = live
    stops.forEach(stop => stop())
    peers = 0
    stops =
      next && live
        ? live.map(app => {
            let previous = 0
            return watchPeer(app, next, n => {
              if (n === previous) return
              peers += n - previous
              previous = n
              changed()
            })
          })
        : []
    changed()
  }
  let disconnect: Cancel
  const subscribe = (listener: () => void) => {
    if (session.aborted) return () => {}
    listeners.add(listener)
    if (listeners.size === 1) {
      const offStore = store.subscribe((s, before) => {
        if (
          s.me?.username !== before.me?.username ||
          s.settings.p2p !== before.settings.p2p ||
          canOpenLetters(s) !== canOpenLetters(before)
        )
          sync()
      })
      const offClient = client.subscribe(sync)
      const offPeers = identities.subscribe(sync)
      if (typeof document !== 'undefined') document.addEventListener('visibilitychange', refresh)
      disconnect = () => {
        offStore()
        offClient()
        offPeers()
        if (typeof document !== 'undefined')
          document.removeEventListener('visibilitychange', refresh)
        session.removeEventListener('abort', disconnect)
        sync()
      }
      session.addEventListener('abort', disconnect, { once: true })
      sync()
    }
    return () => {
      if (listeners.delete(listener) && !listeners.size) disconnect()
    }
  }
  return {
    hosted: { get: () => hosted, subscribe, refresh, initial: () => null },
    unread: { get: () => (hosted?.inbox ?? 0) + peers, subscribe, initial: () => 0 },
  }
}

// Desktop, phone, Home and both folder layouts can be mounted together.
const sessions = new WeakMap<AbortSignal, ReturnType<typeof createNavigation>>()
function createNavigation(account: AccountSession, session: AbortSignal) {
  return { compose: composeRequests(account, session), ...watchCounts(account, session) }
}
function navigation(account: AccountSession) {
  const session = account.lifetime.sessionMark()
  let source = sessions.get(session)
  if (!source) {
    source = createNavigation(account, session)
    sessions.set(session, source)
  }
  return source
}

export const hostedLetterCounts = (account: AccountSession) => navigation(account).hosted
export const lettersUnread = (account: AccountSession): Live<number> => navigation(account).unread

export function useLettersUnread(): number {
  const account = useAccount()
  const unread = useStore(() => lettersUnread(account))
  return useSyncExternalStore(unread.subscribe, unread.get, unread.initial)
}
