import { ask, sendTo, signedInTo } from '../asks'
import type { AccountSession } from '../client/session'
import { time } from '../platform/time'
import type { P2pApp } from './app/runtime'
import type { OutEvent, RoomOutHook } from './out_hooks'
import { ops } from '../api/gen'

// Hands what happens in a room to the account's instance for the outgoing webhooks this identity
// keeps there. An event stays queued here until the instance took it for every such webhook; the
// instance sends each event id once, so handing one over again is harmless.

const CHECK_MS = 300_000
const SETTLE_MS = 3_000
const FLUSH_MS = 1_000
const RETRY_MS = 30_000
// Events one call hands over, and the most that wait here per room.
export const BATCH = 50
export const QUEUE_MAX = 500

// One of the account's outgoing webhooks as its instance lists it.
export interface KeptOutHook {
  id: number
  ik: string
  room: string
  hook: string
  enabled: boolean
}

// What the room says about an outgoing webhook the instance lists for this identity: `keep`
// while this identity hands over its events, `drop` once the room removed it or gave it to
// someone else, `wait` while the room is not read here.
export const keepingOut = (
  kept: KeptOutHook,
  me: string,
  room:
    | { awaitingAcl?: boolean; me: string | null; outHooks: readonly RoomOutHook[] }
    | null
    | undefined
): 'keep' | 'drop' | 'wait' => {
  if (kept.ik !== me || !room || room.awaitingAcl) return 'wait'
  if (room.me !== 'join') return 'drop'
  const hook = room.outHooks.find(h => h.id === kept.hook)
  return hook && hook.keeper === me ? 'keep' : 'drop'
}

// Whether a room names a webhook this identity keeps that the instance's list, as last read,
// does not have: the list is older than the webhook, or the instance never got it.
export const unlisted = (
  kept: readonly KeptOutHook[],
  me: string,
  room: string,
  hooks: readonly RoomOutHook[]
) =>
  hooks.some(
    h => h.keeper === me && !kept.some(k => k.ik === me && k.room === room && k.hook === h.id)
  )

// The events of `queue` the webhook sends, a call's worth at a time.
export const batches = (queue: readonly OutEvent[], events: readonly string[], hook?: string) => {
  const mine = queue.filter(
    e =>
      events.includes(e.type) &&
      (e.type !== 'automation.action' || (!!hook && e.destination === hook))
  )
  const out: OutEvent[][] = []
  for (let i = 0; i < mine.length; i += BATCH) out.push(mine.slice(i, i + BATCH))
  return out
}

// `queue` with `more` added, keeping the newest when it is full.
export const queued = (queue: readonly OutEvent[], more: readonly OutEvent[]) =>
  [...queue, ...more].slice(-QUEUE_MAX)

const read = (servers: Record<string, { awaitingAcl?: boolean }>) =>
  Object.values(servers).filter(v => !v.awaitingAcl).length

export const startP2pOutHooks = (account: AccountSession, app: P2pApp) => {
  const username = account.store.getState().me?.username
  if (!username) return () => {}
  let stopped = false
  let running: Promise<void> | null = null
  let again = false
  let kept: KeptOutHook[] | null = null
  const waiting = new Map<string, OutEvent[]>()
  const on = () => {
    const s = account.store.getState()
    return (
      !stopped &&
      app.isCurrent() &&
      signedInTo(account) &&
      s.me?.username === username &&
      !s.guest &&
      s.settings.p2p &&
      s.settings.outgoing_webhooks === true
    )
  }
  // The room as this device reads it now. Its webhooks come from the room's records and not from
  // the view, which hears of a new record a moment later.
  const roomOf = (room: string) => {
    const view = app.useP2p.getState().servers[room]
    return view && { ...view, outHooks: app.p2pServer.outHooksOf(room) ?? view.outHooks }
  }
  const refresh = async (me: string) => {
    const listed = await sendTo(account, ask.call(ops.list_out_hooks, {}))
    const list: KeptOutHook[] = []
    for (const hook of listed.webhooks) {
      const state = keepingOut(hook, me, roomOf(hook.room))
      if (state === 'drop')
        await sendTo(account, ask.call(ops.delete_out_hook, { path: { id: hook.id } })).catch(
          () => {}
        )
      else list.push(hook)
    }
    kept = list
  }
  // Hands over what waits for `room`. Whether nothing of it is left to try again.
  const drain = async (room: string, me: string) => {
    const queue = waiting.get(room) ?? []
    if (!queue.length) return true
    const view = roomOf(room)
    let sent = true
    for (const hook of kept ?? []) {
      if (hook.room !== room || hook.ik !== me || !hook.enabled) continue
      const state = keepingOut(hook, me, view)
      if (state === 'wait') return false
      if (state === 'drop') continue
      const events = view?.outHooks.find(h => h.id === hook.hook)?.events ?? []
      for (const batch of batches(queue, events, hook.hook)) {
        if (!on()) return false
        try {
          await sendTo(
            account,
            ask.call(ops.push_out_events, {
              path: { id: hook.id },
              body: { events: batch.map(({ destination: _, ...event }) => event) },
            })
          )
        } catch {
          sent = false
          break
        }
      }
    }
    if (sent) {
      const left = (waiting.get(room) ?? []).filter(e => !queue.includes(e))
      if (left.length) waiting.set(room, left)
      else waiting.delete(room)
    }
    return sent
  }
  // When the list was last read again for a webhook it lacked.
  let caughtUp = -Infinity
  const pass = async (list: boolean) => {
    const st = app.useP2p.getState()
    const me = st.me
    if (!on() || !me || st.elsewhere) return
    const behind = () =>
      [...waiting.keys()].some(room => unlisted(kept ?? [], me, room, roomOf(room)?.outHooks ?? []))
    if (list || kept === null) await refresh(me)
    else if (behind() && time().now() - caughtUp >= RETRY_MS) {
      caughtUp = time().now()
      await refresh(me)
    }
    let left = false
    for (const room of [...waiting.keys()]) if (!(await drain(room, me))) left = true
    if (left) retry()
  }
  let listNext = true
  const check = (list: boolean) => {
    listNext ||= list
    if (running) {
      again = true
      return
    }
    running = (async () => {
      do {
        again = false
        const list = listNext
        listNext = false
        await pass(list).catch(() => retry())
      } while (again && !stopped)
      running = null
    })()
  }
  const timers = new Map<string, () => void>()
  const soon = (key: string, ms: number, list: boolean) => {
    if (timers.has(key)) return
    timers.set(
      key,
      time().after(ms, () => {
        timers.delete(key)
        check(list)
      })
    )
  }
  const retry = () => soon('retry', RETRY_MS, true)
  soon('settle', SETTLE_MS, true)
  const host = app.p2pHost
  host.roomEvents = (room, events) => {
    if (stopped || !events.length) return
    waiting.set(room, queued(waiting.get(room) ?? [], events))
    soon('flush', FLUSH_MS, false)
  }
  host.outHooksChanged = () => check(true)
  const marks = (servers: Record<string, { outHooks?: readonly RoomOutHook[] }>) =>
    Object.values(servers)
      .map(v => (v.outHooks ?? []).map(h => `${h.id}:${h.keeper}`).join())
      .join('|')
  const offView = app.useP2p.subscribe((now, before) => {
    if (
      now.elsewhere !== before.elsewhere ||
      read(now.servers) !== read(before.servers) ||
      (now.servers !== before.servers && marks(now.servers) !== marks(before.servers))
    )
      soon('settle', SETTLE_MS, true)
  })
  const offStore = account.store.subscribe((now, before) => {
    if (now.settings !== before.settings) soon('settle', SETTLE_MS, true)
  })
  const every = time().every(CHECK_MS, () => check(true))
  return () => {
    stopped = true
    host.roomEvents = () => {}
    host.outHooksChanged = () => {}
    for (const off of timers.values()) off()
    timers.clear()
    every()
    offView()
    offStore()
  }
}
