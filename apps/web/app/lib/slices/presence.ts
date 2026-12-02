import { draftSwitches, hostedSwitches } from '../place/features'
import { withStoredChoice } from '../place_presence'
import type { AccountSession } from '../client/session'
// Presence and typing: the queued presence changes and their flush, the snapshots and logs that
// newer member pages are checked against, and who is typing where.

import { nameWithUsername } from '../display_name'
import {
  freshPresence,
  knownPresence,
  missingOnline,
  notePresence,
  presenceDelta,
  presenceSnap,
  snapOnline,
  type PresenceLog,
  type PresenceSnap,
} from '../presence'
import type { RChatState } from '../store_types'
import type { Member, WsEvent } from '../types'
import {
  IDLE,
  TYPING_TTL_MS,
  nextExpiry as nextTypingExpiry,
  nextTyping,
  pruneTypers,
  stopTyping,
  withTyper,
  type TypingMsg,
  type TypingOut,
} from '../typing'
import { mapWhere } from '../window'
import { mapGroups } from '../member_groups'
import { pageVisible, type GetState, type Handlers, type SetState } from './ctx'
import type { Cancel } from '../clock'

export type PresenceChange = {
  server: string
  username: string
  online: boolean
  online_count?: number
  seq: number
}

export const rowOnline = (s: RChatState, server: string, username: string) =>
  s.members[server]?.list.find(m => m.username === username)?.online ??
  s.memberInfo[server]?.[username]?.online

// The state after a batch of presence changes. `known` gives what each change's user was before
// it, so the online count moves only by real changes.
export const applyPresence = (
  s: RChatState,
  batch: PresenceChange[],
  known: (c: PresenceChange) => boolean | undefined
): Partial<RChatState> => {
  const byServer = new Map<string, Map<string, boolean>>()
  const delta = new Map<string, number>()
  const counts = new Map<string, number>()
  for (const c of batch) {
    if (typeof c.online_count === 'number') counts.set(c.server, c.online_count)
    const users = byServer.get(c.server) ?? new Map<string, boolean>()
    users.set(c.username, c.online)
    byServer.set(c.server, users)
    delta.set(c.server, (delta.get(c.server) ?? 0) + presenceDelta(known(c), c.online))
  }
  let servers = s.servers
  let members = s.members
  let hoisted = s.hoisted
  let memberInfo = s.memberInfo
  for (const [server, users] of byServer) {
    const detail = servers[server]
    if (detail) {
      const online_count =
        counts.get(server) ?? Math.max(0, detail.online_count + (delta.get(server) ?? 0))
      if (online_count !== detail.online_count)
        servers = { ...servers, [server]: { ...detail, online_count } }
    }
    const hit = (m: Member) => users.has(m.username) && users.get(m.username) !== m.online
    const seen = (list: Member[]) =>
      mapWhere(list, hit, m => ({ ...m, online: users.get(m.username) ?? m.online }))
    const cache = members[server]
    if (cache) {
      const list = seen(cache.list)
      if (list !== cache.list) members = { ...members, [server]: { ...cache, list } }
    }
    hoisted = mapGroups(hoisted, server, seen)
    const loaded = memberInfo[server]
    if (loaded) {
      let next: Record<string, Member | null> | null = null
      for (const [username, online] of users) {
        const cur = loaded[username]
        if (!cur || cur.online === online) continue
        next ??= { ...loaded }
        next[username] = { ...cur, online }
      }
      if (next) memberInfo = { ...memberInfo, [server]: next }
    }
  }
  return { servers, members, hoisted, memberInfo }
}

export const presenceSlice = (set: SetState, get: GetState, { acct }: { acct: AccountSession }) => {
  const home = acct.conn
  const presence: PresenceChange[] = []
  const presenceLogs = new Map<string, PresenceLog>()
  const presenceSnaps = new Map<string, PresenceSnap>()
  const presenceDrops = new Map<string, number>()
  let presenceSeq = 0
  let presenceFrame = false

  const knownOnline = (server: string, username: string) => {
    const noted = knownPresence(presenceLogs.get(server), presenceSnaps.get(server), username)
    if (noted !== undefined) return noted
    return rowOnline(get(), server, username)
  }

  const flushPresence = () => {
    presenceFrame = false
    const batch = presence.splice(0)
    if (!batch.length) return
    const was = new Map<PresenceChange, boolean | undefined>()
    for (const c of batch) {
      was.set(c, knownOnline(c.server, c.username))
      const log = presenceLogs.get(c.server) ?? new Map()
      const lost = notePresence(log, c.username, c.online, c.seq)
      if (lost) presenceDrops.set(c.server, lost.seq)
      presenceLogs.set(c.server, log)
    }
    set(s => applyPresence(s, batch, c => was.get(c)))
  }

  const applySnapshot = (ev: Extract<WsEvent, { type: 'presence_snapshot' }>) => {
    flushPresence()
    presenceSeq += 1
    const snap = presenceSnap(ev.online, ev.online_count, presenceSeq)
    presenceSnaps.set(ev.server, snap)
    const fix = <T extends { username: string; online: boolean }>(m: T) => {
      const online = snapOnline(snap, m.username)
      return online === undefined || online === m.online ? m : { ...m, online }
    }
    set(s => {
      const out: Partial<RChatState> = {}
      const detail = s.servers[ev.server]
      if (detail && detail.online_count !== ev.online_count)
        out.servers = { ...s.servers, [ev.server]: { ...detail, online_count: ev.online_count } }
      const cache = s.members[ev.server]
      if (cache) {
        const list = mapWhere(cache.list, m => fix(m) !== m, fix)
        if (list !== cache.list) out.members = { ...s.members, [ev.server]: { ...cache, list } }
      }
      const hoisted = mapGroups(s.hoisted, ev.server, list =>
        mapWhere(list, m => fix(m) !== m, fix)
      )
      if (hoisted !== s.hoisted) out.hoisted = hoisted
      const known = s.memberInfo[ev.server]
      if (known) {
        let next: Record<string, Member | null> | null = null
        for (const [username, m] of Object.entries(known)) {
          if (!m || fix(m) === m) continue
          next ??= { ...known }
          next[username] = fix(m)
        }
        if (next) out.memberInfo = { ...s.memberInfo, [ev.server]: next }
      }
      return out
    })
  }

  const queuePresence = (ev: Extract<WsEvent, { type: 'presence_changed' }>) => {
    presenceSeq += 1
    const { server, username, online, online_count } = ev
    presence.push({ server, username, online, online_count, seq: presenceSeq })
    if (presenceFrame) return
    presenceFrame = true
    if (pageVisible()) acct.time.frame(flushPresence)
    else acct.time.after(16, flushPresence)
  }

  // Member rows fetched since `since`, with the presence noted while they were in flight.
  const fresh = <T extends { username: string; online: boolean }>(
    server: string,
    rows: T[],
    since: number
  ) => freshPresence(rows, presenceLogs.get(server), presenceSnaps.get(server), since)

  // Up to `limit` names known online in `server` that no loaded or looked-up row covers.
  const missing = (server: string, limit: number) => {
    const s = get()
    return missingOnline(
      s.members[server]?.list ?? [],
      s.memberInfo[server],
      presenceLogs.get(server),
      presenceSnaps.get(server),
      limit
    )
  }

  // The seq of the newest change in `server` that its log no longer holds.
  const dropped = (server: string) => presenceDrops.get(server) ?? 0

  const forgetServer = (name: string) => {
    presenceLogs.delete(name)
    presenceSnaps.delete(name)
    presenceDrops.delete(name)
  }

  const forget = () => {
    presence.length = 0
    presenceLogs.clear()
    presenceSnaps.clear()
    presenceDrops.clear()
  }

  // A thread indicator can arrive before its root is open. Keep its actual delivery place
  // alongside the active indicators, so later switch changes can clear the right thread.
  const places = new Map<string, { server: string | null; channel: number | null }>()
  const allowsTyping = (scope: string) => {
    const s = get()
    const place = places.get(scope)
    const choices = place ? hostedSwitches(s, place.server, place.channel) : draftSwitches(s, scope)
    return choices.part('typing') !== null
  }
  let outgoing: TypingOut = IDLE
  let typingTimer: Cancel | null = null

  const sendTyping = (msgs: TypingMsg[]) => {
    for (const msg of msgs) home.ws.sendTyping(msg)
  }

  const armTyping = () => {
    typingTimer?.()
    typingTimer = null
    const typing = get().typing
    for (const scope of places.keys()) if (!typing[scope]) places.delete(scope)
    const next = nextTypingExpiry(typing)
    if (next === null) return
    typingTimer = acct.time.after(Math.max(next - acct.time.now() + 50, 50), () => {
      typingTimer = null
      set(s => ({ typing: pruneTypers(s.typing, acct.time.now()) }))
      armTyping()
    })
  }

  const forgetTyping = (sendStop: boolean) => {
    if (sendStop) sendTyping(stopTyping(outgoing))
    outgoing = IDLE
    places.clear()
    typingTimer?.()
    typingTimer = null
    set({ typing: {} })
  }

  const refreshTypingFeatures = () => {
    if (outgoing.scope !== null && !allowsTyping(outgoing.scope)) outgoing = IDLE
    const { typing } = get()
    const denied = Object.keys(typing).filter(scope => !allowsTyping(scope))
    if (!denied.length) return
    const next = { ...typing }
    for (const scope of denied) delete next[scope]
    set({ typing: next })
    armTyping()
  }

  const noteTyper = (scope: string, username: string, name: string, on: boolean) => {
    const { typing } = get()
    const next = withTyper(
      typing,
      scope,
      username,
      on ? { name, until: acct.time.now() + TYPING_TTL_MS } : null
    )
    if (next === typing) return
    set({ typing: next })
    armTyping()
  }

  const noteTyping = (scope: string, active: boolean) => {
    const { typingOn, me, guest } = get()
    if (!typingOn || !me || guest || !allowsTyping(scope)) return
    // The instance thread panel can remain open alongside the peer conversation.
    const visible = scope.startsWith('t') || !acct.identities.coversView()
    const { next, send } = nextTyping(outgoing, scope, active && visible, acct.time.now())
    outgoing = next
    sendTyping(send)
  }

  const handlers = {
    presence_changed: ev => {
      queuePresence(ev)
    },
    presence_snapshot: ev => {
      applySnapshot(ev)
    },
    presence_mode: ev => {
      set(s =>
        s.me?.username === ev.username ? { me: { ...s.me, appear_offline: ev.appear_offline } } : {}
      )
    },
    presence_choice: ev => {
      set(s =>
        s.me?.username === ev.username
          ? { presenceChoices: withStoredChoice(s.presenceChoices, ev.server, ev.choice) }
          : {}
      )
    },
    typing: ev => {
      const { typingOn, me, blocked } = get()
      if (!typingOn || ev.username === me?.username || blocked[ev.username]) return
      if (ev.until > 0) {
        const allowed =
          ev.server !== undefined
            ? hostedSwitches(get(), ev.server, ev.channel_id)
            : draftSwitches(get(), ev.scope)
        if (allowed.part('typing') === null) return
        if (ev.server !== undefined)
          places.set(ev.scope, { server: ev.server, channel: ev.channel_id })
      }
      const name = nameWithUsername({ username: ev.username, display_name: ev.display_name })
      noteTyper(ev.scope, ev.username, name, ev.until > 0)
    },
  } satisfies Handlers

  return {
    handlers,
    knownOnline,
    seq: () => presenceSeq,
    fresh,
    missing,
    dropped,
    forgetServer,
    forget,
    forgetTyping,
    refreshTypingFeatures,
    noteTyper,
    noteTyping,
  }
}
