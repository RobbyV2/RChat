import { plainLine } from '../../replies'
import type { MarkAllExtra } from '../../store_types'
import { p2pUnread } from '../alerts'
import { isEventId, readFwdSrc, type EditContent, type MsgContent } from '../content'
import { displayName } from '../contacts'
import type { EventRecord, P2pStore } from '../db'
import { textHash, vouchedFiles, type HeldOriginal } from '../../forward_pill'
import type { UserRef } from '../../types'
import { mayKeepCopy } from '../disappear'
import { editOf, expiryMsOf, loadMessages, messageActs, viewOf, type P2pMessage } from '../dm'
import { pingGroups, type PingDisplay, type PingRec, type PingText } from '../inbox'
import { pingAlive, pingText, readerHasTarget, readPings } from '../ping_log'
import type { Preview } from './reader_inbox'
import type { Linked, LinkQuery, Origin } from './reader_links'
import type { P2pState } from './store'
import type { P2pParts } from './scope'
import { time } from '../../platform/time'

export function createInboxPart(
  parts: Pick<P2pParts, 'viewing' | 'store' | 'dms' | 'calls' | 'servers' | 'account'>
) {
  const state = parts.store
  const { useP2p, p2pHost } = state

  // ----- Inbox -----

  const pingLogged = () => {
    useP2p.setState(st => ({ pingLog: st.pingLog + 1 }))
  }

  const edits = new Set<(targets: ReadonlySet<string>) => void>()
  const visible = (p: PingRec) => {
    const view = useP2p.getState()
    const contact = view.contacts.find(c => c.ik === p.actor)
    if (!view.enabled || contact?.state === 'blocked') return false
    if (p.ch === null) return !!contact && view.rooms[p.room]?.peer === p.actor
    const room = view.servers[p.room]
    return (
      room?.me === 'join' &&
      !room.awaitingAcl &&
      (!p.groups || pingGroups(p, view).length > 0) &&
      room.channels.some(c => c.id === p.ch && !c.gone) &&
      parts.viewing.peerVisible(view, p.room, p.ch)
    )
  }
  // A holder response is usable only with the exact rows and the same holder.
  const previews = new WeakMap<PingDisplay, (p: PingRec) => Preview>()
  const confirmed = new WeakMap<PingRec, string>()
  const p2pPings = {
    visible,
    canPreview(p: PingRec) {
      if (!visible(p)) return false
      if (p.ch === null || !useP2p.getState().reader) return true
      const stream = state.reader?.pages?.holder
      return !!stream && confirmed.get(p) === stream
    },
    onEdit(listener: (targets: ReadonlySet<string>) => void) {
      edits.add(listener)
      return () => {
        edits.delete(listener)
      }
    },

    // The noted pings and the read positions, from the running node's database or the stored one.
    async read(): Promise<{ list: PingRec[]; readSeq: Map<string, number> } | null> {
      const current = parts.dms.currentSession()
      const remote = await state.reader?.pages?.inbox()
      if (!current()) return null
      if (remote === null) throw new Error('P2P inbox unavailable')
      if (remote !== undefined) return remote
      const s = await parts.dms.readDb()
      if (!s || !current()) return null
      // A missing node during startup has no rows. A database failure belongs to the
      // source's retry UI and must never look like a successful empty page.
      return state.pingLog && state.store === s ? state.pingLog.read() : readPings(s)
    },

    async display(pings: readonly PingRec[], text = true): Promise<PingDisplay> {
      const pages = state.reader?.pages
      const stream = pages?.holder
      const remote = await pages?.previews(
        pings.map(p => p.id),
        text
      )
      if (remote !== undefined) {
        const display: PingDisplay = new Map()
        const rows = new Map(pings.map((p, i) => [p, remote?.[i] ?? null]))
        previews.set(display, p => {
          if (state.reader?.pages !== pages || pages?.holder !== stream || !visible(p)) return null
          const row = rows.get(p)
          if (
            row &&
            typeof row === 'object' &&
            row.expiresAtMs !== undefined &&
            row.expiresAtMs <= time().now()
          )
            return null
          return row ?? null
        })
        return display
      }
      const servers = state.servers
      if (!servers || useP2p.getState().reader) return new Map()
      const rows = pings.filter(
        p => p.ch !== null && parts.viewing.peerVisible(useP2p.getState(), p.room, p.ch)
      )
      if (!rows.length) return new Map()
      const allowed = await servers.inboxDisplay(rows)
      return servers === state.servers ? allowed : new Map()
    },

    async text(p: PingRec, display: PingDisplay): Promise<PingText | null> {
      const preview = previews.get(display)
      if (preview) {
        const row = preview(p)
        const stream = state.reader?.pages?.holder
        if (!row || typeof row !== 'object' || !stream) return null
        confirmed.set(p, stream)
        return row
      }
      const s = await parts.dms.readDb()
      if (!s) return null
      const servers = state.servers
      const visible = () => {
        const view = useP2p.getState()
        return (
          p.ch === null ||
          (servers &&
            servers === state.servers &&
            !view.reader &&
            parts.viewing.peerVisible(view, p.room, p.ch))
        )
      }
      if (!visible()) return null
      const text = await pingText(s, p, undefined, display)
      return parts.dms.dbNow() === s && visible() ? text : null
    },

    async alive(p: PingRec, display: PingDisplay) {
      const preview = previews.get(display)
      if (preview) return !!preview(p)
      const s = await parts.dms.readDb()
      if (!s) return false
      if (p.ch !== null) {
        const view = useP2p.getState()
        if (!parts.viewing.peerVisible(view, p.room, p.ch)) return false
        const reader = state.reader
        if (view.reader && reader?.store === s && reader.me === view.me) {
          const room = view.servers[p.room]
          if (
            room?.me !== 'join' ||
            room.awaitingAcl ||
            !room.channels.some(c => c.id === p.ch && !c.gone)
          )
            return false
          return (await readerHasTarget(s, p)) && state.reader === reader
        }
      }
      return pingAlive(s, p, undefined, display)
    },

    // Marks pings read. Only the tab that runs P2P writes.
    async mark(ids: string[]) {
      if (!ids.length) return
      if (!state.pingLog) {
        if (useP2p.getState().enabled) p2pHost.toast(parts.calls.ELSEWHERE_TEXT)
        throw new Error('P2P inbox is read-only here')
      }
      await state.pingLog.markOrThrow(ids)
    },
  }

  // What "Mark all as read" adds for P2P: conversations and joined servers that show unread, as
  // Home's Unread card lists them.
  const p2pMarkAll = (): MarkAllExtra => {
    const u = p2pUnread(useP2p.getState(), p2pHost.prefs(), time().now())
    return {
      pending: u.dms.unread || u.dms.pings > 0 || u.servers.length > 0,
      mark: () => {
        parts.dms.p2pDm.markAllRead()
        for (const v of Object.values(useP2p.getState().servers))
          if (v.me === 'join') parts.servers.p2pServer.markAllRead(v.id)
      },
    }
  }

  // Opens a conversation or server channel at a message.
  const p2pOpenAt = async (room: string, ch: string | null, id: string) => {
    if (ch === null) {
      const peer = useP2p.getState().rooms[room]?.peer
      if (!peer) return
      parts.account.p2p.openHome()
      await parts.dms.p2pDm.openDm(peer)
    } else {
      if (!(await parts.servers.p2pServer.open(room, ch))) return
      await channelLoaded(room, ch)
    }
    const chat = useP2p.getState().chat
    if (chat?.room !== room || (chat.ch ?? null) !== ch) return
    const root = ch === null ? null : await state.servers?.messages.threadOf(id).catch(() => null)
    if (root) {
      await parts.dms.p2pDm.jumpTo(root)
      await parts.servers.p2pThread.open(root, id)
    } else await parts.dms.p2pDm.jumpTo(id)
  }

  const channelLoaded = (room: string, ch: string) =>
    new Promise<void>(resolve => {
      const done = (st: P2pState) => st.chat?.room !== room || st.chat.ch !== ch || !st.chat.loading
      if (done(useP2p.getState())) return resolve()
      const stop = () => {
        timer()
        off()
        resolve()
      }
      const off = useP2p.subscribe(st => {
        if (done(st)) stop()
      })
      const timer = time().after(5000, stop)
    })

  // The newest page of a conversation or channel as stored here (the palette's index).
  const p2pRecent = async (room: string, ch: string | null): Promise<P2pMessage[] | null> => {
    const current = parts.dms.currentSession()
    const me = parts.dms.meNow()
    if (!me || (ch && !parts.viewing.peerVisible(useP2p.getState(), room, ch))) return null
    const limit = state.limits.dm.page
    try {
      const remote = await state.reader?.pages?.read({
        kind: 'chat',
        room,
        ch: ch ?? undefined,
        opts: { limit },
      })
      if (!current()) return null
      if (remote !== undefined) return remote?.messages ?? null
      if (ch !== null)
        return state.servers
          ? (await state.servers.loadChannel(room, ch, { limit })).messages
          : null
      const peer = useP2p.getState().rooms[room]?.peer
      const s = await parts.dms.readDb()
      return s && peer && current()
        ? (await loadMessages(s.db, room, me, peer, { limit }, state.limits)).messages
        : null
    } catch {
      return null
    }
  }
  // Both tabs check current access. A link can outlive a permission change
  // or a contact, including while its lookup is in flight.
  const readableLink = ({ room, ch }: Pick<Linked, 'room' | 'ch'>) => {
    const st = useP2p.getState()
    if (ch === null) {
      const peer = st.rooms[room]?.peer
      return !!peer && st.contacts.some(c => c.ik === peer && c.state !== 'blocked')
    }
    const server = st.servers[room]
    return (
      server?.me === 'join' &&
      !server.awaitingAcl &&
      server.channels.some(c => c.id === ch && !c.gone) &&
      parts.viewing.peerVisible(st, room, ch)
    )
  }

  // A copied DM identifies its source by the signed event without naming the conversation.
  const localLink = async (sourceRoom: string | null, ch: string | null, event: string) => {
    const s = await parts.dms.readDb()
    const me = parts.dms.meNow()
    if (!s || !me) return
    const rec = await s.event(event)
    if (
      !rec ||
      rec.type !== 'msg' ||
      rec.redacted ||
      rec.purged ||
      (rec.chan ?? null) !== ch ||
      (sourceRoom === null ? ch !== null : rec.room !== sourceRoom)
    )
      return
    const room = rec.room
    const readable = () => {
      const st = useP2p.getState()
      return (
        parts.dms.dbNow() === s &&
        (ch === null ? !!st.rooms[room] : parts.viewing.peerVisible(st, room, ch))
      )
    }
    if (!readable()) return
    const peer = useP2p.getState().rooms[room]?.peer
    const rows =
      ch === null
        ? peer && (await viewOf(s.db, room, [rec], me, peer, state.limits.dag.walk))
        : (
            await (rec.thread
              ? state.servers?.views.loadThreadAround(room, rec.thread, event)
              : state.servers?.views.loadAround(room, ch, event))
          )?.messages
    const row = rows && rows.find(m => m.id === event)
    return row &&
      readable() &&
      !row.slowHidden &&
      !row.unreadable &&
      messageActs(row, false, row.sender === me).forward
      ? { row, room, ch }
      : undefined
  }

  const messageAtLink = async (room: string | null, ch: string | null, event: string) => {
    const pages = state.reader?.pages
    const stream = pages?.holder
    const remote = await pages?.link(room, ch, event)
    if (state.reader?.pages !== pages || pages?.holder !== stream) return
    if (remote !== undefined) return remote && readableLink(remote) ? remote.row : undefined
    return (await localLink(room, ch, event))?.row
  }

  // What this identity holds of a message, by its event id: a live message in one of its
  // conversations, or in a channel of one of its servers that it sees, with what it says. Read
  // once per id, and again when an edit or a redaction aimed at it (or at an original it copies)
  // arrives; whether it shows follows the current state.
  const HELD_MAX = 500
  const CHAIN_MAX = 3
  const held = new Map<string, { at: HeldOriginal | null; watch: string[]; titled: boolean }>()
  const heldFns = new Set<() => void>()
  let heldRev = 0
  let heldEpoch = 0
  const clearHeld = () => {
    heldEpoch++
    if (!held.size) return
    held.clear()
    heldRev++
    for (const fn of heldFns) fn()
  }

  const remember = (ev: string, at: HeldOriginal | null, watch: string[], titled: boolean) => {
    held.delete(ev)
    if (held.size >= HELD_MAX) held.delete(held.keys().next().value!)
    held.set(ev, { at, watch, titled })
  }

  const shown = (st: P2pState, at: HeldOriginal | null | undefined) => {
    if (!at) return at
    if (state.reader?.pages?.active && !readableLink(at)) return null
    if (at.ch === null) return st.rooms[at.room] ? at : null
    return parts.viewing.peerTarget(st, at.room, at.ch) ? at : null
  }

  // A copy held as an original vouches only when its own original, which this identity holds
  // and sees, vouches for it, up to CHAIN_MAX copies deep. `chain` collects the copies and
  // originals read; `watch` those and the edits read, which a redaction may take back.
  const readHeld = async (
    s: P2pStore,
    ev: string,
    chain: string[],
    watch: string[],
    titled = false,
    forReader = false
  ): Promise<HeldOriginal | null> => {
    chain.push(ev)
    watch.push(ev)
    const rec = await s.event(ev).catch(() => undefined)
    const c =
      rec?.type === 'msg' && !rec.redacted && !rec.purged ? (rec.wire.c as MsgContent | null) : null
    if (!rec || !c) return null
    // A link can still navigate by id. The original lookup caches text hashes,
    // file references and thread titles, so it must never vouch for a timed post.
    if (rec.layer === 'c' ? !(await mayKeepCopy(rec, id => s.event(id))) : expiryMsOf(rec) !== null)
      return null
    const ch = rec.chan ?? null
    // An empty title marks a verified root without retaining message text for ordinary links.
    const root = rec.thread ? {} : { threadTitle: '' }
    if (forReader) {
      const link = await localLink(rec.room, ch, ev)
      if (!link || !readableLink(link)) return null
      if (!rec.thread && titled)
        root.threadTitle = link.row.fwd
          ? 'Forwarded message'
          : plainLine(link.row.body).slice(0, 120)
    } else if (!rec.thread && titled && ch && state.servers) {
      const page = await state.servers.views.loadAround(rec.room, ch, ev).catch(() => null)
      const row = page?.messages.find(m => m.id === ev)
      if (
        !row ||
        row.removed ||
        row.slowHidden ||
        row.unreadable ||
        row.unavailable ||
        row.noThread
      )
        return null
      root.threadTitle = row.fwd ? 'Forwarded message' : plainLine(row.body).slice(0, 120)
    }
    if (c.fwd) {
      const inner = readFwdSrc(c.fwd)
      if (!inner.ev || chain.length >= CHAIN_MAX || chain.includes(inner.ev)) return null
      const first = shown(
        useP2p.getState(),
        await readHeld(s, inner.ev, chain, watch, false, forReader)
      )
      const atts = first && vouchedFiles(inner, first)
      if (!first || !atts) return null
      return {
        ...root,
        ...(!rec.thread && titled && ch === null ? { threadTitle: 'Forwarded message' } : {}),
        room: rec.room,
        ch,
        sender: first.sender,
        ts: [inner.ts],
        texts: [textHash(inner.body)],
        atts,
      }
    }
    const related = await s.db
      .getAllFromIndex('events', 'room_target', [rec.room, ev])
      .catch(() => [] as EventRecord[])
    const edits = related.flatMap(e => {
      if (e.type !== 'edit' || e.sender !== rec.sender) return []
      watch.push(e.id)
      const body = (e.wire.c as EditContent | null)?.body
      return !e.redacted && typeof body === 'string' ? [textHash(body)] : []
    })
    if (!forReader && !rec.thread && titled && ch === null) {
      const edit = editOf(
        rec,
        related.filter(e => !e.redacted && !e.purged)
      )
      const body = (edit?.wire.c as EditContent | null)?.body ?? c.body
      root.threadTitle = plainLine(body).slice(0, 120)
    }
    return {
      ...root,
      room: rec.room,
      ch,
      sender: rec.sender,
      ts: [rec.wire.ev.ts, rec.effTs],
      texts: [textHash(c.body), ...edits],
      atts: c.att ?? [],
    }
  }

  const serveLink = async (q: LinkQuery): Promise<Linked | Origin | null> => {
    const s = state.store
    const view = useP2p.getState()
    if (!s || !view.countsLoaded || view.reader || view.me !== state.node?.ik) return null
    const epoch = heldEpoch
    if (q.kind === 'link') {
      const link = await localLink(q.room, q.ch, q.id)
      return link && s === state.store && epoch === heldEpoch && readableLink(link) ? link : null
    }
    const watch: string[] = []
    const at = await readHeld(s, q.id, [], watch, q.title, true)
    return at && s === state.store && epoch === heldEpoch && readableLink(at) ? { at, watch } : null
  }

  const readAgain = async (
    ev: string,
    titled = held.get(ev)?.titled ?? false
  ): Promise<HeldOriginal | null> => {
    if (!isEventId(ev)) return null
    const current = parts.dms.currentSession()
    const pages = state.reader?.pages
    const stream = pages?.holder
    const epoch = heldEpoch
    const remote = await pages?.origin(ev, titled)
    if (!current()) return null
    const s = remote === undefined ? await parts.dms.readDb() : null
    if (!current() || (remote === undefined && !s)) return null
    const watch = remote?.watch ?? []
    const at = s ? await readHeld(s, ev, [], watch, titled) : (remote?.at ?? null)
    if (!current() || pages?.holder !== stream) return null
    if (heldEpoch !== epoch) return readAgain(ev, titled)
    const was = held.get(ev)
    if (!titled && was?.titled) return readAgain(ev, true)
    remember(ev, at, watch, titled)
    if (!was || JSON.stringify(was.at) !== JSON.stringify(at)) {
      heldRev += 1
      for (const fn of heldFns) fn()
    }
    return shown(useP2p.getState(), at) ?? null
  }

  // An original found before is not read again here; one not found yet (it may arrive later) is.
  const locateEvent = async (ev: string, title = false) => {
    const known = held.get(ev)
    return known?.at && (!title || known.titled)
      ? (shown(useP2p.getState(), known.at) ?? null)
      : readAgain(ev, title || known?.titled)
  }

  // What the last look found, without looking again: undefined before the first answer.
  const eventPlace = (ev: string) => shown(useP2p.getState(), held.get(ev)?.at)

  // Edits and redactions aimed at `targets` arrived: the originals they touch are read again.
  const heldTouched = (targets: string[]) => {
    heldEpoch++
    const changed = new Set(targets)
    for (const listener of edits) listener(changed)
    for (const [ev, entry] of held) if (entry.watch.some(id => changed.has(id))) void readAgain(ev)
  }

  const onHeld = (fn: () => void) => {
    heldFns.add(fn)
    return () => void heldFns.delete(fn)
  }

  // The original's author as this identity names them: a contact's petname first, then the name
  // a server member or the author gives themselves.
  const heldAuthor = (at: HeldOriginal): UserRef => {
    const st = useP2p.getState()
    const c = st.contacts.find(x => x.ik === at.sender)
    const room = at.ch === null ? undefined : at.room
    const member = c || !room ? undefined : st.servers[room]?.members.find(m => m.ik === at.sender)
    const name = c ? displayName(c) : member?.name || parts.servers.profileName(at.sender, room)
    return parts.dms.p2pUser(at.sender, name)
  }

  return {
    pingLogged,
    p2pPings,
    p2pMarkAll,
    p2pOpenAt,
    channelLoaded,
    p2pRecent,
    messageAtLink,
    serveLink,
    clearHeld,
    locateEvent,
    eventPlace,
    heldTouched,
    onHeld,
    heldRevision: () => heldRev,
    heldAuthor,
  }
}
