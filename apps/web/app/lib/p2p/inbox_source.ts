import { toHex } from '../bytes'
import { loaded } from '../crypto/load'
import { sha256 } from '../crypto/hash'
import { utf8 } from './canonical'
import { peerOrigin } from '../inbox/origin'
import { p2pName } from '../names'
import { create } from 'zustand'
import type { InboxAdapter, InboxEntry, InboxView } from '../inbox'
import { badgeOf, groupKindsShown, type NotifyPrefs } from '../notify'
import type { AccountSession } from '../client/session'
import { setGroupCounts, storedView } from './group_counts'
import type { P2pState } from './app'
import { type P2pApp } from './app/runtime'
import { displayName } from './contacts'
import {
  byCounter,
  counterKey,
  markAllTargets,
  newerFirst,
  peerInboxId,
  pagePings,
  pingEntry,
  pingGroups,
  pingInView,
  pingUnread,
  pingVisible,
  type PingDisplay,
  type PingRec,
  type PingWorld,
} from './inbox'
import { time } from '../platform/time'
import type { Cancel } from '../clock'

export const worldOf = (st: P2pState, readSeq: ReadonlyMap<string, number>): PingWorld => ({
  readSeq,
  dms: new Map(Object.values(st.rooms).map(r => [r.id, r.peer])),
  contacts: new Set(st.contacts.map(c => c.ik)),
  blocked: new Set(st.contacts.filter(c => c.state === 'blocked').map(c => c.ik)),
  servers: st.servers,
})

// Whether a ping badges: its conversation or channel isn't set to "Nothing".
export const pingNotifies = (prefs: NotifyPrefs, p: Pick<PingRec, 'room' | 'ch'>) =>
  badgeOf(
    prefs,
    p.ch === null ? { kind: 'p2p', room: p.room } : { kind: 'p2pc', room: p.room, ch: p.ch }
  )

// A room's group pings follow the member's current roles. The All tab includes suppressed
// addressed groups; the Unread tab and badges follow the room's notification settings.
const groupListed = (p: PingRec, w: PingWorld, prefs: NotifyPrefs, unread: boolean) => {
  if (!p.groups && p.kind !== 'everyone' && p.kind !== 'here' && p.kind !== 'role') return true
  const kinds = pingGroups(p, w)
  return (unread ? groupKindsShown(prefs, { kind: 'p2ps', room: p.room }, kinds) : kinds).length > 0
}

// The pings a view lists (before those whose message is gone drop out).
export const listedIn =
  (view: InboxView, w: PingWorld, prefs: NotifyPrefs) =>
  (p: PingRec): boolean =>
    pingVisible(p, w) &&
    pingInView(p, view) &&
    groupListed(p, w, prefs, view.unread) &&
    (!view.unread || (pingUnread(p, w.readSeq) && pingNotifies(prefs, p)))

// Keep both worker replies and simultaneous database reads bounded even with a large
// user-selected log. A display decision is consumed only with its original records.
async function inspectPings<T>(
  app: P2pApp,
  rows: readonly PingRec[],
  read: (p: PingRec, display: PingDisplay) => Promise<T>
) {
  const out: T[] = []
  const batch = 48
  const mark = app.owner.lifetime.sessionMark()
  const me = app.useP2p.getState().me
  for (let at = 0; at < rows.length; at += batch) {
    if (mark.aborted || app.useP2p.getState().me !== me || !app.isCurrent()) return []
    const page = rows.slice(at, at + batch)
    const display = await app.p2pPings.display(page)
    out.push(...(await Promise.all(page.map(p => read(p, display)))))
  }
  return out
}

// Expiring a stored DM reduces its byte count without advancing its arrival sequence.
type Checked = Map<string, { seq: number; bytes?: number; ok: boolean }>

// Unread pings the list can show, by counter (`{room}` or `{room}/{channel}`).
const listedActivity = async (checked: Checked, app: P2pApp) => {
  const { p2pPings, useP2p } = app
  const snap = await p2pPings.read().catch(() => null)
  const st = useP2p.getState()
  if (!snap || !st.enabled) return null
  const w = worldOf(st, snap.readSeq)
  if (
    snap.list.some(
      p => p.ch !== null && st.servers[p.room]?.awaitingAcl && pingUnread(p, w.readSeq)
    )
  )
    return null
  const prefs = app.owner.store.getState().notifyPrefs
  const unread = snap.list.filter(p => pingUnread(p, w.readSeq))
  const rows = unread.filter(p => pingVisible(p, w) && groupListed(p, w, prefs, true))
  const next: Checked = new Map()
  const missing: PingRec[] = []
  for (const p of rows) {
    const seq = st.rooms[p.room]?.seq ?? st.servers[p.room]?.seq ?? -1
    const bytes = st.rooms[p.room]?.bytes
    const was = checked.get(p.id)
    if (was && was.seq === seq && was.bytes === bytes) next.set(p.id, was)
    else {
      missing.push(p)
      next.set(p.id, { seq, bytes, ok: false })
    }
  }
  const ok = await inspectPings(app, missing, p2pPings.alive)
  if (ok.length !== missing.length) return null
  missing.forEach((p, i) => {
    next.get(p.id)!.ok = ok[i]
  })
  const live = rows.filter(p => next.get(p.id)?.ok)
  const addressed = new Set(live.map(p => p.id))
  const changes = new Map<string, number>()
  for (const p of unread) {
    if (!p.groups && p.kind !== 'everyone') continue
    const delta = Number(addressed.has(p.id)) - Number(!p.uncounted)
    if (!delta) continue
    const key = counterKey(p)
    const n = (changes.get(key) ?? 0) + delta
    if (n) changes.set(key, n)
    else changes.delete(key)
  }
  return {
    checked: next,
    by: byCounter(live),
    mentions: new Set(
      live
        .filter(p => pingInView(p, { kind: 'mentions', place: null, unread: false }))
        .map(counterKey)
    ),
    changes,
  }
}

const emptyMentions: ReadonlySet<string> = new Set()
const createListedPings = () =>
  create<{ by: ReadonlyMap<string, number>; mentions: ReadonlySet<string>; loaded: object | null }>(
    () => ({
      loaded: null,
      by: new Map(),
      mentions: emptyMentions,
    })
  )

const listedByApp = new WeakMap<P2pApp, ReturnType<typeof createListedPings>>()

export const listedStore = (app: P2pApp) => {
  const existing = listedByApp.get(app)
  if (existing) return existing
  const store = createListedPings()
  listedByApp.set(app, store)
  return store
}

export const listedMentions = (app: P2pApp, state: P2pState) => {
  const { loaded, mentions } = listedStore(app).getState()
  return loaded && loaded === state.countsLoaded ? mentions : emptyMentions
}

// What the bell and the tab title count of P2P: each counter that badges, but no more than the
// unread pings the list can show there (pings by blocked people, on deleted messages, in servers
// left, or noted before the log, can't be shown or cleared there).
export const p2pPingCount = (
  st: Pick<P2pState, 'rooms' | 'servers'>,
  prefs: NotifyPrefs,
  listed: ReadonlyMap<string, number>
) => {
  const counted = (room: string, ch: string | null, pings: number) =>
    pingNotifies(prefs, { room, ch })
      ? Math.min(pings, listed.get(counterKey({ room, ch })) ?? 0)
      : 0
  let n = 0
  for (const r of Object.values(st.rooms)) n += counted(r.id, null, r.pings)
  for (const v of Object.values(st.servers))
    for (const [ch, c] of Object.entries(v.chans)) n += counted(v.id, ch, c.pings)
  return n
}

const inputsOf = {
  rooms: (st: P2pState) =>
    Object.values(st.rooms)
      .map(r => `${r.id}:${r.peer}:${r.seq}:${r.bytes}:${r.pings}:${r.unread}`)
      .join(),
  servers: (st: P2pState) =>
    Object.values(st.servers)
      .map(
        v =>
          `${v.id}:${v.me}:${v.myRoles?.join('/') ?? ''}:${v.awaitingAcl}:${v.seq}:${v.channels.map(c => c.id + (c.gone ? '!' : '') + (c.sensitive ? '*' : '')).join('/')}:${Object.entries(
            storedView(v).chans
          )
            .map(([ch, c]) => `${ch}=${c.pings}/${c.readSeq}`)
            .join('/')}`
      )
      .join(),
  contacts: (st: P2pState) => st.contacts.map(c => `${c.ik}:${c.state}`).join(),
}

// What the listed pings depend on changed: the log, read positions, counters, stored content,
// places or contacts (not typing or presence).
const pingSourceChanged = (st: P2pState, prev: P2pState) =>
  st.countsLoaded !== prev.countsLoaded ||
  st.enabled !== prev.enabled ||
  st.me !== prev.me ||
  st.reader !== prev.reader

export const pingInputsChanged = (st: P2pState, prev: P2pState) =>
  pingSourceChanged(st, prev) ||
  st.pingLog !== prev.pingLog ||
  (st.rooms !== prev.rooms && inputsOf.rooms(st) !== inputsOf.rooms(prev)) ||
  (st.servers !== prev.servers && inputsOf.servers(st) !== inputsOf.servers(prev)) ||
  (st.contacts !== prev.contacts && inputsOf.contacts(st) !== inputsOf.contacts(prev))

// Keeps the listed pings up to date (counted again `inbox.recountMs` after a change); returns
// the cleanup.
export const startP2pPings = (account: AccountSession, app: P2pApp, delay?: number) => {
  if (app.owner !== account) throw new Error('P2P inbox owner mismatch')
  const { useP2p, p2p } = app
  const listed = listedStore(app)
  let stopped = false
  let checked: Checked = new Map()
  let mark = account.lifetime.sessionMark()
  let run = 0
  let timer: Cancel | null = null
  const recount = () => {
    timer = null
    const mine = ++run
    if (mark !== account.lifetime.sessionMark()) {
      checked = new Map()
      mark = account.lifetime.sessionMark()
    }
    const current = mark
    const loaded = useP2p.getState().countsLoaded
    void listedActivity(checked, app).then(
      activity => {
        if (
          mine === run &&
          current === account.lifetime.sessionMark() &&
          loaded === useP2p.getState().countsLoaded
        ) {
          checked = activity?.checked ?? new Map()
          setGroupCounts(useP2p, activity?.changes ?? new Map())
          listed.setState({
            by: activity?.by ?? new Map(),
            mentions: activity?.mentions ?? emptyMentions,
            loaded: activity ? loaded : null,
          })
        }
      },
      () => {}
    )
  }
  const changed = () => {
    run += 1
    if (listed.getState().mentions.size) listed.setState({ mentions: emptyMentions })
    if (!timer) timer = time().after(delay ?? p2p.limits().inbox.recountMs, recount)
  }
  const off = useP2p.subscribe((st, prev) => {
    if (pingSourceChanged(st, prev)) checked = new Map()
    if ((st.countsLoaded || prev.countsLoaded) && pingInputsChanged(st, prev)) changed()
  })
  const offViewing = account.viewing.useViewing.subscribe((s, prev) => {
    if (s.revision === prev.revision) return
    checked = new Map()
    changed()
  })
  const offPrefs = account.store.subscribe((s, prev) => {
    if (s.notifyPrefs !== prev.notifyPrefs) changed()
  })
  recount()
  return () => {
    if (stopped) return
    stopped = true
    off()
    offPrefs()
    offViewing()
    setGroupCounts(useP2p, new Map())
    timer?.()
    run += 1
    listed.setState({ by: new Map(), mentions: emptyMentions, loaded: null })
  }
}

// Saved sender conditions never contain public keys. Including our own key also keeps a
// replacement identity in the same local slot from inheriting another identity's matches.
export const peerSender = (adapter: string, own: string, actor: string) =>
  toHex(sha256(utf8(JSON.stringify(['inbox.sender.v1', adapter, own, actor]))))

const actorName = (st: P2pState, p: PingRec, app: P2pApp) => {
  if (p.ch !== null) return app.memberName(p.room, p.actor)
  const c = st.contacts.find(x => x.ik === p.actor)
  return c ? displayName(c) : 'Someone'
}

// P2P mentions, @everyone, replies and reactions, from the pings this browser noted.
export const createP2pInbox = (app: P2pApp): InboxAdapter => {
  const account = app.owner
  const { useP2p, p2pPings, p2p } = app
  const listed = listedStore(app)
  const id = peerInboxId(app.localId)
  const active = () => account.identities.get(app.localId) === app && app.isCurrent()
  const owns = (entry: InboxEntry) => entry.adapter === id
  const allowedPing = (p: PingRec) => {
    const st = useP2p.getState()
    if (!st.enabled || st.contacts.some(c => c.ik === p.actor && c.state === 'blocked'))
      return false
    if (p.ch === null)
      return st.rooms[p.room]?.peer === p.actor && st.contacts.some(c => c.ik === p.actor)
    const room = st.servers[p.room]
    return (
      !st.reader &&
      room?.me === 'join' &&
      !room.awaitingAcl &&
      (!p.groups || pingGroups(p, st).length > 0) &&
      room.channels.some(c => c.id === p.ch && !c.gone) &&
      app.peerVisible(st, p.room, p.ch)
    )
  }
  const preview = (entry: InboxEntry) =>
    active() &&
    owns(entry) &&
    (entry.expiresAtMs === undefined || entry.expiresAtMs > account.time.now()) &&
    allowedPing(entry.raw as PingRec)
  const subscribeAccess = (onChange: () => void) =>
    useP2p.subscribe((st, prev) => {
      if (
        st.enabled !== prev.enabled ||
        st.account !== prev.account ||
        st.me !== prev.me ||
        st.reader !== prev.reader ||
        st.elsewhere !== prev.elsewhere ||
        st.movingAt !== prev.movingAt ||
        (st.status === 'moved' && prev.status !== 'moved')
      ) {
        onChange()
        return
      }
      if (st.contacts !== prev.contacts) {
        const states = new Map(st.contacts.map(c => [c.ik, c.state]))
        if (
          prev.contacts.some(
            c => !states.has(c.ik) || (c.state === 'mutual' && states.get(c.ik) !== 'mutual')
          ) ||
          st.contacts.some(
            c =>
              c.state === 'blocked' &&
              !prev.contacts.some(old => old.ik === c.ik && old.state === 'blocked')
          )
        ) {
          onChange()
          return
        }
      }
      if (st.servers === prev.servers) return
      for (const [room, before] of Object.entries(prev.servers)) {
        const after = st.servers[room]
        if (after === before || before.me !== 'join') continue
        if (
          !after ||
          after.me !== 'join' ||
          (after.awaitingAcl && !before.awaitingAcl) ||
          before.myRoles?.some(role => !after.myRoles?.includes(role))
        ) {
          onChange()
          return
        }
        if (before.channels === after.channels) continue
        const channels = new Map(after.channels.map(c => [c.id, c]))
        if (
          before.channels.some(c => {
            const next = channels.get(c.id)
            return (
              !next ||
              (!c.gone && next.gone) ||
              (c.send && !next.send) ||
              (!c.sensitive && next.sensitive)
            )
          })
        ) {
          onChange()
          return
        }
      }
    })
  return {
    id,
    canList: preview,
    identityLabel: () => useP2p.getState().name || 'P2P identity',
    origin: entry => (preview(entry) ? peerOrigin(app, entry) : null),
    actorName: entry => p2pName(entry.actor.display_name),
    canPreview: preview,
    previewTarget: entry => {
      const p = entry.raw as PingRec
      return active() && owns(entry) && p.ch
        ? (app.peerTarget(useP2p.getState(), p.room, p.ch) ?? null)
        : null
    },
    load: async (view, cursor) => {
      const mark = account.lifetime.sessionMark()
      const snap = active() ? await p2pPings.read() : null
      const st = useP2p.getState()
      if (!active() || mark !== account.lifetime.sessionMark() || !snap || !st.enabled)
        return { entries: [], next: null }
      const w = worldOf(st, snap.readSeq)
      const prefs = account.store.getState().notifyPrefs
      const list = snap.list.filter(listedIn(view, w, prefs)).sort(newerFirst)
      const { page, next } = pagePings(list, cursor, p2p.limits().inbox.pageSize)
      const texts = await inspectPings(app, page, p2pPings.text)
      const latest = useP2p.getState()
      if (
        !active() ||
        mark !== account.lifetime.sessionMark() ||
        !latest.enabled ||
        latest.me !== st.me
      )
        return { entries: [], next: null }
      const current = worldOf(latest, snap.readSeq)
      const allowed = listedIn(view, current, account.store.getState().notifyPrefs)
      const senders = new Map<string, string>()
      const entries = page.flatMap((p, i) => {
        const t = texts[i]
        if (!t || !allowed(p)) return []
        const entry = pingEntry(p, current, actorName(latest, p, app), t, id)
        if (!preview(entry)) return []
        if (latest.me && loaded()) {
          const token = senders.get(p.actor) ?? peerSender(id, latest.me, p.actor)
          senders.set(p.actor, token)
          entry.peerSender = token
        }
        return [entry]
      })
      return { entries, next }
    },
    markRead: async entry => {
      if (preview(entry)) await p2pPings.mark([(entry.raw as PingRec).id])
    },
    markSome: async rows => {
      if (active()) await p2pPings.mark(rows.filter(preview).map(e => (e.raw as PingRec).id))
    },
    markAll: async (view, shown) => {
      const mark = account.lifetime.sessionMark()
      const snap = active() ? await p2pPings.read() : null
      if (!active() || mark !== account.lifetime.sessionMark()) return
      if (!snap) throw new Error('P2P inbox unavailable')
      const w = worldOf(useP2p.getState(), snap.readSeq)
      const list = snap.list.filter(listedIn(view, w, account.store.getState().notifyPrefs))
      const recs = shown.filter(preview).map(e => e.raw as PingRec)
      await p2pPings.mark(
        markAllTargets(list, view, recs, snap.readSeq)
          .filter(allowedPing)
          .map(p => p.id)
      )
    },
    open: entry => {
      const p = entry.raw as PingRec
      if (!preview(entry)) return
      account.identities.show(app)
      return app.p2pOpenAt(p.room, p.ch, p.kind === 'reaction' ? (p.target ?? p.id) : p.id)
    },
    countReady: () => {
      const loaded = useP2p.getState().countsLoaded
      return active() && !!loaded && listed.getState().loaded === loaded
    },
    count: () =>
      active()
        ? p2pPingCount(
            useP2p.getState(),
            account.store.getState().notifyPrefs,
            listed.getState().by
          )
        : 0,
    subscribeAccess,
    subscribeRows: onChange => {
      const offAccess = subscribeAccess(() => onChange('invalidate'))
      const offEdit = p2pPings.onEdit(targets =>
        onChange('invalidate', entry => {
          const row = entry.raw as PingRec
          return (
            targets.has(row.id) ||
            (!!row.target && targets.has(row.target)) ||
            (!!row.thread && targets.has(row.thread)) ||
            (!!entry.edit && targets.has(entry.edit))
          )
        })
      )
      const offStore = useP2p.subscribe((st, prev) => {
        if (
          pingInputsChanged(st, prev) ||
          st.name !== prev.name ||
          (st.contacts !== prev.contacts &&
            st.contacts.some(
              (c, i) => !prev.contacts[i] || displayName(c) !== displayName(prev.contacts[i])
            ))
        )
          onChange()
      })
      const offViewing = account.viewing.useViewing.subscribe((s, prev) => {
        if (s.revision !== prev.revision) onChange('invalidate')
      })
      return () => {
        offAccess()
        offEdit()
        offStore()
        offViewing()
      }
    },
    subscribe: onChange => {
      const offP2p = useP2p.subscribe((st, prev) => {
        if (
          st.rooms !== prev.rooms ||
          st.servers !== prev.servers ||
          st.countsLoaded !== prev.countsLoaded ||
          st.enabled !== prev.enabled
        )
          onChange()
      })
      const offListed = listed.subscribe(onChange)
      const offPrefs = account.store.subscribe((st, prev) => {
        if (st.notifyPrefs !== prev.notifyPrefs) onChange()
      })
      return () => {
        offP2p()
        offListed()
        offPrefs()
      }
    },
  }
}
