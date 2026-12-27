import { peerRoomEvents } from './room_events'
import { pingWords } from '../../ping_words'
import { watchedNow } from './watched'
import { samePic, picFiles } from '../pictures'
import type { Narrowing } from '../../search_query'
import type { RuleHide } from '../rule_hide'
import type { DeviceRuns } from '../../automation_device'
import type { Runnable } from '../server/runner'
import { guestLabel } from '../../guest_voice'
import { guestIdOf } from '../voice_guests'
import { roomSwitches } from '../../place/features'
import type { ShownPerson } from '../../people'
import type { StatusChoice } from '../../place_presence'
import {
  allowsAlert,
  followsThread,
  groupKindsShown,
  messageAlert,
  pingToast,
  resolve as resolveNotify,
} from '../../notify'
import type { RoomExtras } from '../../profile_fields'
import type { LockSecs, LockState, ResetField } from '../../profile_reset'
import { roomLookOf, shownUser } from '../../server_profile'
import type { ProfilesMode, SeparatorStyle, UserRef } from '../../types'
import type { CategoryPatch, SeparatorPatch } from '../server/categories'
import { BanExpiry } from '../ban_expiry'
import type { P2pDatabase, P2pStore, RoomRecord } from '../db'
import { loadDmThread, loadDmThreadAround, loadDmThreads, type P2pMessage } from '../dm'
import { metaOf, readCache } from '../dag'
import { knownRules, rulesOf, type AdminFact } from '../acl/rules'
import { countedView } from '../group_counts'
import { cachedSummary } from '../server/load'
import { categoryViews, channelViews, roleViews, separatorViews } from '../server/views'
import { keyId } from '../keys'
import { displayName } from '../contacts'
import type { WireV2 } from '../event_v2'
import { slowChanged } from '../roles'
import type { RoleMetaPatch } from '../server/roles'
import type { TicketOp } from '../server/ticket_ops'
import type { ReportAbout } from '../server/reports'
import type {
  P2pAutomationHost,
  P2pDocHost,
  P2pJoinHost,
  P2pWaitingHost,
} from '../../automation_source'
import type { GateHost } from '../member_gate'
import { parseRoomPause, pauseUntil } from '../../invite_rules'
import { parseFileKeep } from '../file_expiry'
import { roomHooks } from '../hooks'
import { bridgesIn, parseVisitors, type VisitorsChange } from '../visitors'
import { roomFrames, type FrameChange } from '../room_frames'
import { roomOutHooks } from '../out_hooks'
import type { ReportStatus } from '../../reports'
import {
  parseCode,
  parseLink,
  ServerError,
  type ChannelPatch,
  type SearchHit,
  type SearchQuery,
  type ServerArrival,
  type ServerView,
} from '../server/types'
import type { Servers } from '../server'
import { unsentText } from '../flows'
import { membershipOf, roomColor, type HistoryVis } from '../state'
import { p2pAbout, type AboutChange } from '../../server_about'
import { parseP2pMemberList, type P2pMemberListChange } from '../../member_list'
import { parseRoomColors, type RoomColorsChange } from '../../server_colors'
import { resolvedChoices } from '../../features/register'
import type { FeatureChoices } from '../../features/state'
import { parseRoomJoin, type JoinMode } from '../../join_modes'
import type { LetIn } from '../server'
import type { P2pState, P2pThread } from './store'
import type { ReaderPage } from './reader_pages'
import { deadlineList } from '../../deadline_list'
import { expired } from '../disappear'
import { sealEarlier } from '../seal_earlier'
import { replaceDeviceKey, replacing } from '../device_rekey'
import { identityScopeKey } from './host'
import type { IdentityScope, P2pParts } from './scope'
import { time } from '../../platform/time'
import type { Cancel } from '../../clock'

// What a server's onboarding screens act through.
type OnboardingHost = P2pDocHost &
  P2pJoinHost &
  P2pWaitingHost &
  GateHost & { readonly db: P2pDatabase }

// Messages stored here that match (search panel). `from` is matched against member names.
export interface P2pSearchArgs {
  q: string
  from: string
  ch: string | null
  hasFile: boolean
  beforeTs: number | null
  afterTs: number | null
  narrow?: Narrowing
}
export const serverScope = (room: string) => ({ kind: 'p2ps', room }) as const

export const channelScope = (room: string, ch: string) => ({ kind: 'p2pc', room, ch }) as const

export const threadPings = (c: { threads?: Record<string, number> }) =>
  Object.values(c.threads ?? {}).reduce((a, b) => a + b, 0)

export type Counts = { unread: number; pings: number; threads?: Record<string, number> }

export const threadsSig = (c: Counts, seq: number) =>
  `${seq}:${c.pings}:${Object.entries(c.threads ?? {})
    .map(([t, n]) => `${t}=${n}`)
    .join()}`

// Whether reading a channel can be skipped: nothing unread, only thread pings left, and those
// checked at this position already.
export const channelReadSkips = (c: Counts, seq: number, checked: string | undefined) =>
  !c.unread && c.pings <= threadPings(c) && (!threadPings(c) || checked === threadsSig(c, seq))

// Invites to servers, with the about this device holds for them (none before it syncs).
const inviteRows = (sv: Servers) =>
  sv.codes.invites().map(r => ({
    room: r.id,
    name: r.name ?? 'P2P server',
    from: r.invite?.from ?? '',
    at: r.invite?.at ?? 0,
    about: p2pAbout({ ...sv.sumOf(r.id).about, pic: r.invite?.pic }),
    color: roomColor(sv.sumOf(r.id)),
  }))

export function createServersPart(
  parts: Pick<P2pParts, 'viewing' | 'store' | 'dms' | 'inbox' | 'calls' | 'attachments'>,
  scope: IdentityScope
) {
  const state = parts.store
  const { useP2p, p2pHost, chatKey, threadKey, threadScope, emptySearch, writeHome } = state

  // ----- Servers -----

  const { canView, cancelViewing, leaveVisit, requestViewing, useViewing } = scope.owner.viewing

  const readerView = async (s: P2pStore, r: RoomRecord, ik: string): Promise<ServerView> => {
    const sum = r.legacy ? null : cachedSummary(await readCache(metaOf(s.db), r.id, r.server))
    const me = sum && knownRules(sum.rules) ? membershipOf(sum, ik) : null
    return countedView(useP2p, {
      id: r.id,
      name: r.name ?? 'P2P server',
      color: null,
      about: p2pAbout(sum?.about ?? null),
      memberList: parseP2pMemberList(sum?.memberList ?? null),
      colors: parseRoomColors(sum?.colors ?? null),
      features: resolvedChoices(sum?.features ?? null) ?? {},
      join: parseRoomJoin(sum?.joinMode ?? null),
      pause: parseRoomPause(sum?.joins ?? null),
      fileKeep: parseFileKeep(sum?.files ?? null),
      hooks: roomHooks(sum?.hooks),
      outHooks: roomOutHooks(sum?.hooksOut),
      hooksManaged: false,
      visitors: parseVisitors(sum?.visitors ?? null),
      bridgesIn: bridgesIn(parseVisitors(sum?.visitors ?? null), sum?.members),
      frames: roomFrames(sum?.frames),
      awaitingAcl: !r.legacy && sum?.rules == null,
      rules: rulesOf(sum?.rules),
      me,
      joining: false,
      owner: null,
      owners: [],
      perms: 0,
      rank: [-Infinity, ''],
      history: 'shared',
      profiles: sum?.profiles ?? 'all',
      changeProfile: false,
      profile: r.profile ?? {},
      profileLock: { locked: false },
      store: { on: false, earlier: false },
      system: { ch: null, join: true, leave: true },
      systemPick: null,
      channels: sum && me === 'join' ? channelViews(sum, ik, me, state.limits.display) : [],
      categories: sum && me === 'join' ? categoryViews(sum, state.limits.display) : [],
      separators: sum && me === 'join' ? separatorViews(sum) : [],
      roles: sum && me === 'join' ? roleViews(sum, state.limits.server) : [],
      myRoles: me === 'join' ? (sum?.members[ik]?.roles ?? []) : [],
      everyone: 0,
      members: [],
      online: 0,
      joined: 0,
      chans: r.chans ?? {},
      seq: r.lastSeq,
      gap: false,
      full: r.full,
      readOnly: null,
      voice: {},
      mods: [],
      reached: [],
      reapply: [],
      joinWait: null,
      conflict: false,
      syncing: null,
      checkpoint: null,
      upgraded: false,
      disputed: false,
      next: null,
      prev: null,
      carry: null,
      migrateDiff: null,
    })
  }

  const refreshServers = () => {
    const sv = state.servers
    if (!sv) return
    const out: Record<string, ServerView> = {}
    for (const r of sv.serverRooms()) {
      if (r.invite) continue
      const v = sv.views.view(r.id)
      if (v) out[r.id] = countedView(useP2p, v)
    }
    useP2p.setState({
      servers: out,
      coOwnerAsks: sv.emitter.coOwnerAsks(),
      transferAsks: sv.transfer.transferAsks(),
      serverInvites: inviteRows(sv),
    })
  }

  const refreshServer = async (room: string) => {
    const sv = state.servers
    if (!sv) return
    const v = sv.views.view(room)
    const st = useP2p.getState()
    const former = st.servers[room]?.about?.pic
    if (former && v && !samePic(former, v.about.pic)) {
      void parts.attachments.p2pFiles
        .reconcilePictures(new Map([[`about:${room}` as const, picFiles(former).map(f => f.h)]]))
        .catch(() => {})
    }
    const servs = { ...st.servers }
    if (v && !sv.serverRooms().find(r => r.id === room)?.invite)
      servs[room] = countedView(useP2p, v)
    else delete servs[room]
    const typing = { ...st.serverTyping }
    for (const c of v?.channels ?? []) {
      const k = `${room}/${c.id}`
      const list = sv.typingIn(room, c.id)
      if (list.length) typing[k] = list
      else delete typing[k]
    }
    // The open thread's typers (`{room}/{channel}#{root}`).
    for (const k of Object.keys(typing))
      if (k.startsWith(`${room}/`) && k.includes('#')) delete typing[k]
    const th = st.thread
    if (th?.room === room && th.ch) {
      const list = sv.typingIn(room, th.ch, th.root)
      if (list.length) typing[threadKey(th)] = list
    }
    useP2p.setState({
      servers: servs,
      serverTyping: typing,
      coOwnerAsks: sv.emitter.coOwnerAsks(),
      transferAsks: sv.transfer.transferAsks(),
      serverInvites: inviteRows(sv),
      storageFull: (state.dms?.storageFull ?? false) || sv.storageFull,
    })
    const now = useP2p.getState()
    // The open channel went away (deleted, or we left): fall back to the first one.
    if (now.server?.room === room && v) {
      const ch = now.server.ch
      const first = v.channels.find(c => c.kind !== 'voice')?.id ?? null
      if (ch && !v.channels.some(c => c.id === ch)) p2pServer.openChannel(first)
      else if (!ch && first && !st.servers[room]?.channels.length) void p2pServer.openChannel(first)
    }
    if (now.chat?.ch && now.chat.room === room) {
      const ch = now.chat.ch
      await loadChannel(room, ch, true)
      useP2p.setState({ pulling: sv.views.pulling(room) })
      // Slow mode changed, or leaves us out now: the countdown follows.
      const was = st.servers[room]?.channels.find(c => c.id === ch)
      const is = v?.channels.find(c => c.id === ch)
      if (slowChanged(was, is) || (is?.slow && !is.exempt && v?.seq !== st.servers[room]?.seq))
        await readSlow(room, ch)
    }
    if (now.thread?.room === room) await loadThread(true)
    if (now.pins?.room === room) await parts.dms.loadPinList(room)
  }

  const serverTimers = new Map<string, Cancel>()

  const scheduleServer = (room: string) => {
    if (serverTimers.has(room)) return
    serverTimers.set(
      room,
      time().after(30, () => {
        serverTimers.delete(room)
        void refreshServer(room)
      })
    )
  }

  const loadChannel = async (room: string, ch: string, keep = false) => {
    const sv = state.servers
    if (!parts.viewing.peerVisible(useP2p.getState(), room, ch)) return
    if (!sv) {
      const chat = useP2p.getState().chat
      if (state.reader?.pages?.active && chat?.room === room && chat.ch === ch)
        await parts.dms.loadChat(room, '', keep)
      return
    }
    const cur = useP2p.getState().chat
    const same = keep && cur?.room === room && cur.ch === ch
    if (same && cur.newer) return parts.dms.refreshWindow(cur)
    const page = state.limits.dm.page
    const limit = same ? Math.max(page, cur.messages.length) : page
    const gen = parts.dms.jumpGen
    try {
      const { messages, more } = await sv.loadChannel(room, ch, { limit })
      const now = useP2p.getState().chat
      if (now?.room !== room || now.ch !== ch || gen !== parts.dms.jumpGen) return
      useP2p.setState({ chat: { ...now, messages, more, newer: false, loading: false } })
      if (!keep) await readSlow(room, ch)
    } catch {
      // Storage went away: the channel stops loading.
      const now = useP2p.getState().chat
      if (now?.room === room && now.ch === ch && now.loading && gen === parts.dms.jumpGen)
        useP2p.setState({ chat: { ...now, loading: false } })
    }
  }

  // A page of a thread: a server channel's, or a conversation's.
  const threadPage = async (t: P2pThread, opts: { before?: string; limit?: number }) => {
    const me = parts.dms.meNow()
    const peer = useP2p.getState().rooms[t.room]?.peer ?? useP2p.getState().chat?.peer
    const remote = state.reader?.pages?.read({
      kind: 'thread',
      room: t.room,
      ch: t.ch ?? undefined,
      root: t.root,
      opts,
    })
    if (remote) {
      const page = await remote
      if (page !== undefined) return page && { ...page, root: page.root ?? null }
    }
    if (t.ch) return state.servers ? state.servers.loadThread(t.room, t.root, opts) : null
    const s = await parts.dms.readDb()
    return s && me && peer ? loadDmThread(s.db, t.room, t.root, me, peer, opts, state.limits) : null
  }

  // The open thread's root and newest replies (`keep`: at least as many as shown).
  let threadRevision = 0
  const loadThread = async (keep = false) => {
    const t = useP2p.getState().thread
    if (!t) return
    const current = parts.dms.currentSession()
    const revision = ++threadRevision
    const page = state.limits.dm.page
    const limit = keep ? Math.max(page, t.messages.length) : page
    try {
      const got = await threadPage(t, { limit })
      if (!current() || revision !== threadRevision) return
      const now = useP2p.getState().thread
      if (now?.room !== t.room || now.root !== t.root) return
      if (!got) return p2pThread.close()
      useP2p.setState({
        thread: { ...now, head: got.root, messages: got.messages, more: got.more, loading: false },
      })
    } catch {
      // Storage went away: the thread stops loading.
      if (!current() || revision !== threadRevision) return
      const now = useP2p.getState().thread
      if (now?.room === t.room && now.root === t.root && now.loading)
        useP2p.setState({ thread: { ...now, loading: false } })
    }
  }

  const readerThread = (
    room: string,
    ch: string | null,
    root: string,
    page: ReaderPage,
    at?: string
  ) => {
    const chat = useP2p.getState().chat
    if (chat?.room !== room || (chat.ch ?? null) !== ch || (page.root && page.root.id !== root))
      return
    const thread = {
      room,
      ch,
      root,
      head: page.root ?? null,
      messages: page.messages,
      more: page.more,
      loading: false,
    }
    threadRevision++
    useP2p.setState(st => ({
      panel: 'thread',
      threads: null,
      thread,
      search: emptySearch(),
      ...(at ? { focus: { room: threadKey(thread), id: at, n: (st.focus?.n ?? 0) + 1 } } : {}),
    }))
  }

  const p2pThread = {
    // Opens the thread of a top-level message of the open channel or conversation (at one of
    // its replies).
    async open(root: string, at?: string) {
      const st = useP2p.getState()
      const chat = st.chat
      if (!chat) return
      let channel = chat.ch ?? null
      const pages = state.reader?.pages
      if (pages?.active && (at || !chat.messages.some(m => m.id === root))) {
        const current = parts.dms.currentSession()
        const place = { room: chat.room, ch: chat.ch }
        if (at) {
          const around = await pages.read({ ...place, kind: 'around', id: at })
          if (!current()) return
          if (around?.thread === root) return readerThread(chat.room, channel, root, around, at)
        }
        const page = await pages.read({
          ...place,
          kind: 'thread',
          root,
          opts: { limit: state.limits.dm.page },
        })
        if (!current() || page === null) return
        if (page) return readerThread(chat.room, channel, root, page)
      }
      // The holder checks the root and expiry for a row already in the
      // reader's window. A jump can point into another channel.
      if (!state.reader?.pages?.active || !chat.messages.some(m => m.id === root)) {
        const s = await parts.dms.readDb()
        if (!s) return
        const rec = await s.event(root).catch(() => undefined)
        if (
          !rec ||
          rec.room !== chat.room ||
          rec.type !== 'msg' ||
          rec.thread ||
          expired(rec, time().now())
        )
          return
        if (chat.ch && !rec.chan) return
        if (chat.ch && rec.chan && rec.chan !== chat.ch) {
          if (!(await p2pServer.openChannel(rec.chan))) return
          await parts.inbox.channelLoaded(chat.room, rec.chan)
          channel = rec.chan
        }
      }
      const same = st.thread?.room === chat.room && st.thread.root === root
      const head = same ? (st.thread?.head ?? null) : (parts.dms.findMessage(root) ?? null)
      useP2p.setState({
        panel: 'thread',
        threads: null,
        thread: {
          room: chat.room,
          ch: channel,
          root,
          head,
          messages: same ? (st.thread?.messages ?? []) : [],
          more: same ? (st.thread?.more ?? false) : false,
          loading: !same,
        },
        search: emptySearch(),
      })
      if (at === undefined) return loadThread()
      await p2pThread.jumpTo(at)
    },

    close: () =>
      useP2p.setState(st => ({
        panel: st.panel === 'thread' ? null : st.panel,
        thread: null,
        editing: st.editing?.room.includes('#') ? null : st.editing,
        replying: st.replying?.room.includes('#') ? null : st.replying,
      })),

    async loadOlder() {
      const t = useP2p.getState().thread
      if (!t || !t.more || t.loading) return
      useP2p.setState({ thread: { ...t, loading: true } })
      const page = await threadPage(t, { before: t.messages[0]?.sortKey }).catch(() => null)
      const now = useP2p.getState().thread
      if (now?.room !== t.room || now.root !== t.root) return
      useP2p.setState({
        thread: page
          ? {
              ...now,
              messages: [...page.messages, ...now.messages],
              more: page.more,
              loading: false,
            }
          : { ...now, loading: false },
      })
    },

    // A reply of the open thread, loaded around if it isn't shown, and flashed.
    async jumpTo(id: string) {
      const t = useP2p.getState().thread
      if (!t) return
      if (id === t.root) return parts.dms.p2pDm.jumpTo(id)
      if (!t.messages.some(m => m.id === id)) {
        const current = parts.dms.currentSession()
        const remote = await state.reader?.pages?.read({
          kind: 'around',
          room: t.room,
          ch: t.ch ?? undefined,
          id,
        })
        if (!current()) return
        if (remote !== undefined) {
          const now = useP2p.getState().thread
          if (now?.room !== t.room || now.root !== t.root) return
          if (remote?.thread !== t.root) return loadThread()
          return readerThread(t.room, t.ch, t.root, remote, id)
        }
        const s = await parts.dms.readDb()
        if (!current()) return
        const me = parts.dms.meNow()
        const peer = useP2p.getState().rooms[t.room]?.peer ?? useP2p.getState().chat?.peer
        const around = await (
          t.ch
            ? state.servers?.views.loadThreadAround(t.room, t.root, id)
            : s && me && peer
              ? loadDmThreadAround(s.db, t.room, t.root, me, peer, id, state.limits)
              : null
        )?.catch(() => null)
        const now = useP2p.getState().thread
        if (now?.room !== t.room || now.root !== t.root) return
        // The reply no longer shows here (or left the thread): the thread opens as it is.
        if (!around) return loadThread()
        useP2p.setState({
          thread: {
            ...now,
            head: around.root,
            messages: around.messages,
            more: around.more,
            loading: false,
          },
        })
      }
      useP2p.setState(x => ({ focus: { room: threadKey(t), id, n: (x.focus?.n ?? 0) + 1 } }))
    },

    // Read at the bottom: the thread's pings come off the counters and the inbox.
    async markRead() {
      const t = useP2p.getState().thread
      const sv = state.servers
      if (!t) return
      const st = useP2p.getState()
      const counted = t.ch
        ? st.servers[t.room]?.chans[t.ch]?.threads?.[t.root]
        : st.rooms[t.room]?.threads?.[t.root]
      if (!counted) return
      const ids = state.pingLog
        ? await state.pingLog.ofThread(t.room, t.ch, t.root).catch(() => [])
        : []
      if (ids.length) await state.pingLog?.mark(ids).catch(() => 0)
      if (t.ch) await sv?.messages.markThread(t.room, t.ch, t.root).catch(() => {})
      else await state.dms?.markThread(t.room, t.root).catch(() => {})
    },

    // Every thread of the open channel or conversation that shows here, for its Threads list:
    // its root, the sort key of its newest reply, and whether it has unread pings.
    async list(at?: {
      room: string
      ch: string | null
    }): Promise<{ root: P2pMessage; last: string; pinged: boolean }[]> {
      const snapshot = useP2p.getState()
      const chat = at ? { ...at, peer: snapshot.rooms[at.room]?.peer } : snapshot.chat
      const me = parts.dms.meNow()
      if (!chat || !me) return []
      if (
        at &&
        (at.ch
          ? snapshot.servers[at.room]?.me !== 'join' ||
            snapshot.servers[at.room]?.awaitingAcl ||
            !parts.viewing.peerVisible(snapshot, at.room, at.ch)
          : !snapshot.rooms[at.room])
      )
        return []
      const current = parts.dms.currentSession()
      const remote = await state.reader?.pages?.read({
        kind: 'threads',
        room: chat.room,
        ch: chat.ch ?? undefined,
      })
      if (!current()) return []
      if (remote !== undefined) return remote?.threads ?? []
      const s = await parts.dms.readDb()
      if (!s || !current()) return []
      const all = chat.ch
        ? ((await state.servers?.views.listThreads(chat.room, chat.ch)) ?? [])
        : chat.peer
          ? await loadDmThreads(s.db, chat.room, me, chat.peer, state.limits)
          : []
      const pings = state.pingLog
        ? await state.pingLog.threadPings(chat.room, chat.ch ?? null).catch(() => [])
        : []
      const pinged = new Set(pings.map(p => p.thread))
      const counts = chat.ch
        ? useP2p.getState().servers[chat.room]?.chans[chat.ch]?.threads
        : useP2p.getState().rooms[chat.room]?.threads
      return all.map(t => ({
        ...t,
        pinged: pinged.has(t.root.id) || (counts?.[t.root.id] ?? 0) > 0,
      }))
    },
  }

  const authorsNamed = (name: string) => {
    const needle = name.trim().toLowerCase()
    if (!needle) return null
    const out = new Set<string>()
    for (const v of Object.values(useP2p.getState().servers))
      for (const m of v.members)
        if (memberName(v.id, m.ik).toLowerCase().startsWith(needle)) out.add(m.ik)
    for (const c of useP2p.getState().contacts)
      if (displayName(c).toLowerCase().startsWith(needle)) out.add(c.ik)
    const me = parts.dms.meNow()
    if (me && 'me'.startsWith(needle)) out.add(me)
    return [...out]
  }

  // Who a name in a search means, each name looked up once per search.
  const peopleNamed = () => {
    const known = new Map<string, ReadonlySet<string>>()
    return (name: string) => {
      let got = known.get(name)
      if (!got) known.set(name, (got = new Set(authorsNamed(name) ?? [])))
      return got
    }
  }

  let searchGen = 0

  let searchAccess: string | null = null

  const searchable = (st: ReturnType<typeof useP2p.getState>, room: string, ch: string) =>
    parts.viewing.peerVisible(st, room, ch) &&
    roomSwitches(st.servers[room], scope.owner.store.getState().settings, ch).part(
      'message_search'
    ) !== null
  const allowedSearchChannels = () => {
    const st = useP2p.getState()
    return JSON.stringify(
      Object.entries(st.servers)
        .flatMap(([room, server]) =>
          server.channels
            .filter(ch => searchable(st, room, ch.id))
            .map(ch => JSON.stringify([room, ch.id]))
        )
        .sort()
    )
  }

  // While the index is rebuilt (after the upgrade or an import), the panel says results may be
  // missing, until it is complete.
  const watchIndex = () => {
    const sv = state.servers
    if (!sv || sv.indexed) return
    void sv.indexing.then(() =>
      useP2p.setState(st =>
        st.search.indexing ? { search: { ...st.search, indexing: false } } : {}
      )
    )
  }

  const p2pSearch = {
    open() {
      searchGen++
      searchAccess = null
      const indexing = !!state.servers && !state.servers.indexed
      useP2p.setState({ panel: 'search', search: { ...emptySearch(), indexing }, thread: null })
      watchIndex()
    },

    close() {
      searchGen++
      searchAccess = null
      useP2p.setState(st => ({
        panel: st.panel === 'search' ? null : st.panel,
        search: emptySearch(),
      }))
    },

    // A first page (`fresh`) or the next one.
    async run(args: P2pSearchArgs, fresh: boolean) {
      const sv = state.servers
      if (!sv) {
        useP2p.setState({ search: emptySearch() })
        return
      }
      const cur = useP2p.getState().search
      if (!fresh && (cur.loading || cur.next === null)) return
      const gen = fresh ? ++searchGen : searchGen
      const st = useP2p.getState()
      const room = st.server?.room ?? null
      if (
        !roomSwitches(
          room === null ? null : st.servers[room],
          scope.owner.store.getState().settings,
          st.server?.ch ?? null
        ).part('message_search')
      ) {
        useP2p.setState({ search: emptySearch() })
        return
      }
      searchAccess = allowedSearchChannels()
      if (args.ch && (!room || !searchable(st, room, args.ch))) {
        useP2p.setState({ search: emptySearch() })
        return
      }
      const q: SearchQuery = {
        visible: (r, ch) => gen === searchGen && searchable(useP2p.getState(), r, ch),
        q: args.q,
        from: authorsNamed(args.from),
        room: args.ch ? room : null,
        ch: args.ch,
        hasFile: args.hasFile,
        beforeTs: args.beforeTs,
        afterTs: args.afterTs,
        ...(args.narrow ? { narrow: args.narrow, people: peopleNamed() } : {}),
      }
      useP2p.setState(st => ({
        search: fresh
          ? { ...emptySearch(), loading: true, indexing: !sv.indexed }
          : { ...st.search, loading: true },
      }))
      const page =
        q.from?.length === 0
          ? { hits: [], next: null }
          : await sv.search(q, fresh ? null : cur.next).catch((error: unknown) => ({ error }))
      if (gen !== searchGen) return
      if ('error' in page) {
        useP2p.setState(st => ({
          search: { ...st.search, loading: false, failed: page.error },
        }))
        return
      }
      useP2p.setState(st => ({
        search: {
          hits: (fresh ? page.hits : [...st.search.hits, ...page.hits]).filter(h =>
            searchable(st, h.room, h.ch)
          ),
          next: page.next,
          loading: false,
          indexing: !sv.indexed,
        },
      }))
      watchIndex()
    },

    // Opens a hit where it is (its thread for a reply); the panel closes.
    async openHit(hit: SearchHit) {
      if (!searchable(useP2p.getState(), hit.room, hit.ch)) return
      p2pSearch.close()
      await parts.inbox.p2pOpenAt(hit.room, hit.ch, hit.m.id)
    },
  }

  // How long until we may post in a slow-mode channel again.
  const slowReads = new Map<string, symbol>()
  const readSlow = async (room: string, ch: string) => {
    const sv = state.servers
    if (!sv) return
    const key = chatKey({ room, ch })
    const read = Symbol()
    slowReads.set(key, read)
    const left = await sv.roles.slowLeft(room, ch).catch(() => null)
    if (slowReads.get(key) !== read) return
    slowReads.delete(key)
    if (left === null || state.servers !== sv) return
    const until = left > 0 ? time().now() + left : 0
    if ((useP2p.getState().slowUntil[key] ?? 0) === until) return
    useP2p.setState(st => ({ slowUntil: { ...st.slowUntil, [key]: until } }))
  }

  // What a member calls themselves (our petname for contacts first).
  const memberName = (room: string, ik: string) =>
    (guestIdOf(ik) !== null ? guestLabel(ik) : null) ??
    state.servers?.nameOf(ik, room) ??
    useP2p.getState().servers[room]?.members.find(m => m.ik === ik)?.name ??
    'Member'

  // A member as a server shows them: their name there, and the avatar they set for it.
  const memberUser = (room: string, ik: string): UserRef & ShownPerson =>
    shownUser(
      parts.dms.p2pUser(ik, memberName(room, ik)),
      roomLookOf(useP2p.getState().servers[room]?.members.find(m => m.ik === ik))
    )

  // The name an author gives themselves (never our petname, never masked): a forward carries it.
  const profileName = (ik: string, room?: string) => {
    if (state.servers) return state.servers.profileName(ik, room)
    const st = useP2p.getState()
    if (ik === st.ik) return st.name || 'Member'
    return st.contacts.find(c => c.ik === ik)?.name || 'Member'
  }

  // A new message in a server channel: toasts and desktop notifications follow the channel's
  // level (Only @mentions by default), like an instance server.
  const serverArrived = (a: ServerArrival) => {
    if (!parts.viewing.peerVisible(useP2p.getState(), a.room, a.ch)) return
    const timed = a.rec.disappearAt !== undefined
    if (timed && expired(a.rec, time().now())) return
    const st = useP2p.getState()
    // A thread reply is seen in its open thread, read at the bottom.
    const watched = watchedNow(
      st,
      a,
      st.server?.room === a.room && st.chat?.ch === a.ch,
      p2pHost.following
    )
    if (watched) {
      if (a.thread) time().after(0, () => void p2pThread.markRead())
      else void state.servers?.markRead(a.room, a.ch)
      return
    }
    const prefs = p2pHost.prefs()
    const v = st.servers[a.room]
    const kinds = a.addressed ?? (a.ping === 'everyone' ? ([a.ping] as const) : null)
    const ping = kinds ? groupKindsShown(prefs, serverScope(a.room), kinds)[0] : a.ping
    const rule = resolveNotify(prefs, channelScope(a.room, a.ch), time().now())
    const follows = a.thread
      ? followsThread(
          prefs,
          identityScopeKey(scope.localId, threadScope({ room: a.room, ch: a.ch, root: a.thread })),
          true
        )
      : undefined
    if (
      !(ping ? pingToast(rule) : messageAlert(rule, false, follows)) ||
      !allowsAlert(prefs, ping === 'reply' ? 'replies' : ping ? 'mentions' : null, time().now())
    )
      return
    const { room, ch, thread } = a
    const target = a.rec.type === 'msg' ? a.rec.id : a.rec.target
    const c = (timed ? null : a.rec.wire.c) as { body?: string; key?: string } | null
    p2pHost.alert({
      key: `p2p:${a.room}/${a.ch}`,
      actor: memberUser(a.room, a.rec.sender),
      action: ping ? pingWords(ping, c?.key) : '',
      body: timed ? 'Disappearing message' : ping === 'reaction' ? '' : (c?.body ?? ''),
      server: v?.name ?? 'P2P server',
      channel: v?.channels.find(x => x.id === a.ch)?.name ?? null,
      dm: false,
      message: ping !== 'reaction',
      name: memberName(a.room, a.rec.sender),
      generic: ping ? 'New notification' : 'New message',
      go: () =>
        thread ? void parts.inbox.p2pOpenAt(room, ch, target ?? thread) : p2pServer.open(room, ch),
    })
  }

  // Runs `fn` and answers why it failed (null when it worked), for a dialog that shows the
  // reason itself.
  const tryServers = async (fn: (s: Servers) => Promise<unknown>): Promise<string | null> => {
    const sv = state.servers
    if (!sv) return parts.calls.ELSEWHERE_TEXT
    try {
      await fn(sv)
      return null
    } catch (e) {
      return e instanceof Error ? e.message : String(e)
    }
  }

  const withServers = async <T>(
    fn: (s: Servers) => Promise<T>,
    checked = false
  ): Promise<T | null> => {
    try {
      const sv = state.servers
      if (!sv) throw new ServerError(parts.calls.ELSEWHERE_TEXT)
      return await fn(sv)
    } catch (e) {
      if (checked) throw e
      if (e instanceof ServerError && e.who) p2pHost.toast(e.message, e.who)
      else p2pHost.toast(e instanceof Error ? e.message : String(e))
      return null
    }
  }

  // The channel opened last in each server, for this tab.
  const lastChannel = new Map<string, string>()

  // Thread counters already checked on a read, at a stored-content position (`seq`: deletions and
  // hidden content move it too), so reading at the bottom again doesn't redo it.
  const threadsChecked = new Map<string, string>()

  // Reads a channel: thread pings whose reply or root stopped showing come off with it, and the
  // log notes them as seen. The counters are taken before the log, so a ping that arrives meanwhile
  // stays counted.
  const readChannel = async (room: string, ch: string) => {
    const sv = state.servers
    if (!sv) return
    try {
      const counts = sv.messages.threadCounts(room, ch)
      const pings = state.pingLog ? await state.pingLog.threadPings(room, ch) : []
      const dead = await sv.readChannel(room, ch, pings, counts)
      if (dead.length) await state.pingLog?.seen(dead)
    } catch {
      // Storage went away.
    }
    const v = useP2p.getState().servers[room]
    const c = v?.chans[ch]
    if (c) threadsChecked.set(`${room}/${ch}`, threadsSig(c, v.seq))
  }

  const forumCurrent = (room: string, ch: string, sv: Servers) => (): boolean => {
    const s = useP2p.getState()
    return (
      state.servers === sv &&
      scope.current() &&
      scope.owner.mode === 'shown' &&
      scope.owner.identities.viewed()?.localId === scope.localId &&
      s.server?.room === room &&
      s.server.ch === ch &&
      s.servers[room]?.channels.some(c => c.id === ch && c.kind === 'forum') === true &&
      parts.viewing.peerVisible(s, room, ch)
    )
  }

  const p2pServer = {
    // Start a best-effort older-history walk for every channel in this room.
    // The sync layer keeps the four-pull credit and works with older peers too.
    loadOlderHistory(room: string) {
      state.servers?.messages.loadOlder(room)
      useP2p.setState({ pulling: true })
    },
    saveForum: (
      room: string,
      ch: string,
      before: import('../../forum/rules').ForumOptions,
      next: import('../../forum/rules').ForumOptions
    ) =>
      withServers(s => s.forums.saveForum(room, ch, before, next, forumCurrent(room, ch, s)), true),
    forumAction: (
      room: string,
      ch: string,
      target: string,
      action: import('../server/forums').ForumAction
    ) =>
      withServers(
        s => s.forums.applyForumAction(room, ch, target, action, forumCurrent(room, ch, s)),
        true
      ),
    newPost: (
      room: string,
      ch: string,
      body: string,
      forum: import('../../forum/rules').Opening & { allow_replies?: boolean },
      poll?: import('../../api/gen').PollReq
    ) =>
      withServers(s => {
        const current = forumCurrent(room, ch, s)
        if (!current()) throw new ServerError('Forum not found')
        return s.messages.send(room, { ch, body, forum, current, poll })
      }, true),
    // Opens a server (its last channel, or the first one); the P2P home closes.
    open(room: string, ch?: string | null, current?: () => boolean) {
      const v = useP2p.getState().servers[room]
      const pick =
        ch ?? lastChannel.get(room) ?? v?.channels.find(c => c.kind !== 'voice')?.id ?? null
      writeHome(null)
      useP2p.setState({
        home: false,
        dmList: false,
        server: { room, ch: null },
        chat: null,
        panel: null,
        pins: null,
        threads: null,
        thread: null,
        dialog: null,
      })
      return p2pServer.openChannel(pick, current)
    },

    // A voice channel opens its stage, without a conversation.
    async openChannel(ch: string | null, current?: () => boolean): Promise<boolean> {
      cancelViewing()
      const cur = useP2p.getState().server
      if (!cur) return false
      const st = useP2p.getState()
      const channel = st.servers[cur.room]?.channels.find(c => c.id === ch)
      const target = channel && parts.viewing.peerTarget(st, cur.room, channel.id)
      if (ch && !target) return false
      if (target && !canView(target) && !(await requestViewing(target))) return false
      if (
        (current && !current()) ||
        useP2p.getState().server !== cur ||
        (ch && !parts.viewing.peerVisible(useP2p.getState(), cur.room, ch))
      )
        return false
      const kind = channel?.kind
      const text = !!ch && kind !== 'voice'
      if (ch && text) lastChannel.set(cur.room, ch)
      useP2p.setState(st => ({
        server: { room: cur.room, ch },
        chat:
          ch && text
            ? {
                room: cur.room,
                peer: '',
                ch,
                messages: st.chat?.room === cur.room && st.chat.ch === ch ? st.chat.messages : [],
                more: false,
                loading: !(st.chat?.room === cur.room && st.chat.ch === ch),
                readSeq: st.servers[cur.room]?.chans[ch]?.readSeq ?? 0,
                unread: st.servers[cur.room]?.chans[ch]?.unread ?? 0,
                unreadSeq: st.servers[cur.room]?.seq ?? 0,
                missed: [],
              }
            : null,
        pins: null,
        threads: null,
        editing: null,
        replying: null,
        pulling: false,
        thread: st.thread?.room === cur.room && st.thread.ch === ch ? st.thread : null,
        panel:
          st.panel === 'thread' && !(st.thread?.room === cur.room && st.thread.ch === ch)
            ? null
            : st.panel,
      }))
      leaveVisit(target?.key)
      if (ch && text) void loadChannel(cur.room, ch)
      return true
    },

    close: () =>
      useP2p.setState(st => ({
        server: null,
        chat: st.chat?.ch ? null : st.chat,
        pins: st.chat?.ch ? null : st.pins,
        threads: st.chat?.ch ? null : st.threads,
        panel: null,
        thread: null,
      })),

    async create(name: string, coOwners: string[] = []) {
      const room = await withServers(s => s.create(name, coOwners))
      if (room) {
        refreshServers()
        p2pServer.open(room)
      }
      return room
    },

    // Joins with an invite code, or with a room's link (and its password, for a password room).
    async join(code: string, password?: string) {
      const room = await withServers(s =>
        parseLink(code) ? s.codes.joinByLink(code, password) : s.codes.redeem(code)
      )
      if (room) refreshServers()
      return room
    },

    async acceptInvite(room: string) {
      await withServers(s => s.codes.acceptInvite(room))
      refreshServers()
      p2pServer.open(room)
    },

    declineInvite: (room: string) =>
      withServers(s => s.codes.declineInvite(room)).then(refreshServers),

    async leave(room: string) {
      await withServers(s => s.roles.leave(room))
      refreshServers()
    },

    async forget(room: string) {
      const ok = await withServers(s => s.roles.forget(room).then(() => true))
      if (!ok) return
      if (useP2p.getState().server?.room === room) p2pServer.close()
      refreshServers()
    },

    invite: (room: string, ik: string) => withServers(s => s.codes.invite(room, ik)),
    issueCode: (
      room: string,
      ttl: number,
      label = '',
      opts: { ch?: string; max?: number } = {},
      checked = false
    ) => withServers(s => s.issueCode(room, ttl, label, opts), checked),
    revokeCode: (room: string, hash: string) =>
      withServers(s => s.codes.revokeCodeSynced(room, hash)),
    codes: (room: string) => withServers(s => s.codes.codes(room)),
    rename: (room: string, name: string) => withServers(s => s.emitter.setName(room, name)),
    setAbout: (room: string, change: AboutChange) =>
      withServers(s => s.emitter.setAbout(room, change), true),
    setMemberList: (room: string, change: P2pMemberListChange) =>
      withServers(s => s.emitter.setMemberList(room, change)),
    setColors: (room: string, change: RoomColorsChange) =>
      withServers(s => s.emitter.setColors(room, change)),
    // Pauses invites for `hours` (1, 6 or 24; null until resumed), or resumes them.
    pauseInvites: (room: string, hours: number | null) => {
      const until = pauseUntil(hours, Math.floor(time().now() / 1000))
      if (until === undefined) return Promise.resolve('Choose a pause duration.')
      return tryServers(s =>
        s.emitter.setJoinsPause(room, { until: until === null ? null : until * 1000 })
      )
    },
    resumeInvites: (room: string) => tryServers(s => s.emitter.setJoinsPause(room, null)),
    // A new incoming webhook of the room that this identity keeps; null when it could not be made.
    createHook: (room: string, hook: { name: string; ch: string; av?: string | null }) =>
      withServers(s => s.hooks.createHook(room, hook)),
    changeHook: (
      room: string,
      id: string,
      change:
        { name: string; ch: string; av?: string | null } | { takeOver: true } | { remove: true }
    ) => tryServers(s => s.hooks.changeHook(room, id, change)),
    // A new outgoing webhook of the room that this identity keeps; null when it could not be made.
    createOutHook: (room: string, hook: { name: string; events: string[] }) =>
      withServers(s => s.outHooks.createOutHook(room, hook)),
    changeOutHook: (
      room: string,
      id: string,
      change: { name: string; events: string[] } | { takeOver: true } | { remove: true }
    ) => tryServers(s => s.outHooks.changeOutHook(room, id, change)),
    // The room's outgoing webhooks as its records name them now; null when the rooms run in
    // another tab.
    outHooksOf: (room: string) => state.servers?.outHooks.outHooksOf(room) ?? null,
    // Signs a waiting post of a webhook this identity keeps; null when the rooms run in another
    // tab. A refusal of the room is thrown.
    signHookPost: (
      room: string,
      id: string,
      post: { hp: string; body: string; emb: import('../../types').RichEmbed[] }
    ) => (state.servers ? state.servers.hooks.signPost(room, id, post) : Promise.resolve(null)),
    // Keeps the room's files `keep` seconds after they are posted, 0 until removed.
    setFileKeep: (room: string, keep: number) => tryServers(s => s.emitter.setFileKeep(room, keep)),
    // Changes the bridges the room is published through or what visitors may do there.
    setVisitors: (room: string, change: VisitorsChange) =>
      tryServers(s => s.emitter.setVisitors(room, change)),
    // Makes a frame of the room (`id` null), or changes or removes one; the frame's id, or null
    // when the rooms run in another tab. A refusal of the room is thrown.
    saveFrame: (room: string, id: string | null, change: FrameChange) =>
      state.servers ? state.servers.frames.saveFrame(room, id, change) : Promise.resolve(null),
    // Pauses the text of guest `g` in the room for ten minutes.
    pauseGuest: (room: string, g: string) => tryServers(s => s.guestMods.pauseGuest(room, g)),
    // Mutes guest `g` in the room's voice for everyone for a day, or ends that mute.
    muteVoiceGuest: (room: string, g: string, on: boolean) =>
      tryServers(s => s.guestMods.muteVoiceGuest(room, g, on)),
    // Takes guest `g` out of the room's voice for ten minutes.
    disconnectVoiceGuest: (room: string, g: string) =>
      tryServers(s => s.guestMods.disconnectVoiceGuest(room, g)),
    // The public ids and read keys the bridge's instance keeps for the room's frames; null when
    // no bridge answers.
    frameLinks: (room: string) =>
      state.servers
        ? state.servers.frames.frameLinks(room).catch(() => null)
        : Promise.resolve(null),
    setAnnouncement: (
      room: string,
      ch: string,
      change: import('../announcements').AnnouncementChange
    ) => tryServers(s => s.emitter.setAnnouncement(room, ch, change)),
    publishMessage: (room: string, target: string, on: boolean) =>
      tryServers(s => s.messages.publish(room, target, on)),
    followingLists: (room: string, ch: string) =>
      state.servers?.subscriptions.lists(room, ch) ?? { follows: [], followers: [] },
    followChannel: (src: string, sch: string, room: string, ch: string) =>
      withServers(s => s.subscriptions.followChannel(src, sch, room, ch), true),
    changeFollow: (
      room: string,
      id: string,
      change: { channel: string } | { takeOver: true } | { remove: true }
    ) => withServers(s => s.subscriptions.changeFollow(room, id, change), true),
    removeFollower: (room: string, ch: string, id: string) =>
      withServers(s => s.subscriptions.removeFollower(room, ch, id), true),
    setChannelIntake: (
      room: string,
      ch: string,
      change: import('../channel_follows').IntakeChange
    ) => tryServers(s => s.emitter.setChannelIntake(room, ch, change)),
    setChannelFeatures: (room: string, ch: string, change: FeatureChoices) =>
      withServers(s => s.emitter.setChannelFeatures(room, ch, change)),
    setFeatures: (room: string, change: FeatureChoices) =>
      withServers(s => s.emitter.setFeatures(room, change)),
    setJoinMode: (room: string, mode: JoinMode, password?: string, listed?: boolean) =>
      withServers(s => s.emitter.setJoinMode(room, mode, password, listed)),
    linkText: (room: string) => withServers(async s => s.codes.linkText(room)),
    // Reports: sent to the members who handle them (how many took it; 0 when it waits for one to
    // come online), and the ones this device keeps.
    report: (room: string, about: ReportAbout, reason: string, note: string) =>
      withServers(s => s.reports.report(room, about, reason, note)),
    reportBadge: (room: string, about: ReportAbout) =>
      state.servers?.reports.badgeEvidence(room, about) ?? Promise.resolve(null),
    reports: (room: string) => state.servers?.reports.reportsOf(room) ?? Promise.resolve([]),
    // What a server's onboarding screens act through: the servers this tab runs, or null when
    // another tab runs them.
    onboardingHost: (): OnboardingHost | null => state.servers ?? null,
    // What a server's automation screens act through, the same way.
    automationsHost: (): P2pAutomationHost | null => state.servers ?? null,
    leaderboard: (room: string, counter: string, cursor: string | null) =>
      withServers(s => s.leaderboard.getLeaderboard(room, counter, cursor), true),
    setLeaderboardHidden: (room: string, hidden: boolean) =>
      withServers(s => s.leaderboard.setLeaderboardHidden(room, hidden), true),
    noteChannels: (room: string, who: string) =>
      withServers(s => s.memberNotes.noteChannels(room, who), true),
    listNotes: (room: string, who: string, ch: string) =>
      withServers(s => s.memberNotes.listNotes(room, who, ch), true),
    writeNote: (
      room: string,
      who: string,
      ch: string,
      change: { note: string } | { remove: string }
    ) => withServers(s => s.memberNotes.writeNote(room, who, ch, change), true),
    warnMember: (room: string, who: string, reason: string) =>
      withServers(s => s.memberNotes.warn(room, who, reason), true),
    memberCounters: (room: string, ik: string) =>
      withServers(s => s.leaderboard.memberCounters(room, ik), true),
    commands: (room: string) => withServers(s => s.commandRuns.roomCommands(room), true),
    panelOf: (room: string, target: string) =>
      withServers(s => s.presses.panelOf(room, target), true),
    press: (room: string, target: string, cid: string, values: string[]) =>
      withServers(s => s.press(room, target, cid, values), true),
    runCommand: (room: string, ch: string, name: string, args: Record<string, string>) =>
      withServers(s => s.runCommand(room, ch, name, args), true),
    tickets: (room: string) => withServers(s => s.tickets.roomTickets(room), true),
    ticketDo: (room: string, ch: string, op: TicketOp) =>
      withServers(s => s.tickets.ticketDo(room, ch, op)),
    queuedReports: (room: string) => state.servers?.reports.queued(room) ?? Promise.resolve(0),
    reportsRev: () => state.servers?.reportsRev ?? 0,
    setReportStatus: (id: string, status: ReportStatus) =>
      withServers(s => s.reports.setReportStatus(id, status)),
    // Deletes a message of the room, as a moderator may.
    removeMessage: (room: string, id: string) => withServers(s => s.messages.redact(room, id)),
    // Quiet: what this device lists of a room in server search, null for nothing, undefined
    // while this tab runs no servers.
    signedListing: (room: string, ts: number) =>
      state.servers ? state.servers.codes.signedListing(room, ts) : undefined,
    // "Run automations on this device", for this account's identity, and what this device may run
    // of a room's automations.
    automationRuns: () => state.readRuns(state.useP2p.getState().account),
    setAutomationRuns: (runs: DeviceRuns) => state.writeRuns(state.useP2p.getState().account, runs),
    runnables: (room: string): Promise<Runnable[]> =>
      state.servers?.runner.runnables(room) ?? Promise.resolve([]),
    // Dismisses a reply only this account's member sees in `room`.
    dismissOnlyYou: (room: string, id: string) => state.servers?.notices.dismissNotice(room, id),
    // "Also hide what this server's rules flag", for this account's identity.
    setRuleHide: (r: RuleHide) => {
      const { account } = state.useP2p.getState()
      state.writeRuleHide(account, r)
      state.useP2p.setState({ ruleHide: state.readRuleHide(account) })
    },
    // Whether this account's devices let in people who come with a room's link.
    letIn: () => state.readLetIn(state.useP2p.getState().account),
    setLetIn: (on: LetIn) => state.writeLetIn(state.useP2p.getState().account, on),
    // How `room` shows us while we are connected: this device's choice, and what it comes to
    // with the room's rule and the account's setting.
    statusChoice: (room: string): StatusChoice =>
      state.readStatus(state.useP2p.getState().account)[room] ?? 'default',
    setStatusChoice: (room: string, choice: StatusChoice) => {
      state.writeStatus(state.useP2p.getState().account, room, choice)
      state.servers?.statusChanged(room)
    },
    setHistory: (room: string, vis: HistoryVis) =>
      withServers(s => s.emitter.setHistory(room, vis)),
    setStore: (room: string, on: boolean, earlier = false) =>
      withServers(s => s.setStore(room, on, earlier)),
    // Encrypts the earlier messages this device stored of `room` without changing its switch:
    // where the site requires encrypted storage and the room's own switch is off.
    sealEarlierHere: (room: string) => {
      const s = state.store
      if (s) void sealEarlier(s, room, state.limits.search).catch(() => {})
    },
    // Replaces this device's key and seals what the old one sealed again in the background;
    // false when there is nothing to replace or a replacement runs.
    async replaceDeviceKey() {
      const s = state.store
      if (!s) return false
      const started = await replaceDeviceKey(s, state.limits.search)
      if (started) useP2p.setState(st => ({ seal: { ...st.seal, replacing: true } }))
      return started
    },
    // Whether this device sealed anything, and whether a replacement of its key still runs.
    async replacingDeviceKey() {
      const s = state.store
      if (!s) return false
      const now = await replacing(s)
      const sealedAny = s.sealing.sealedAny
      if (state.store === s)
        useP2p.setState(st => ({ seal: { ...st.seal, sealedAny, replacing: now } }))
      return now
    },
    // Asks whether this device can keep a device key (making it), for the settings.
    async checkSealKey() {
      const s = state.store
      if (!s) return
      const available = await s.sealing.available()
      if (state.store === s) useP2p.setState(st => ({ seal: { ...st.seal, available } }))
    },
    setSystem: (room: string, sys: { ch: string | null; join: boolean; leave: boolean }) =>
      withServers(s => s.emitter.setSystem(room, sys)),
    addChannel: (
      room: string,
      name: string,
      kind: import('../server/types').PeerChannelKind = 'text',
      checked = false
    ) => withServers(s => s.addChannel(room, name, { kind }), checked),
    editChannel: (room: string, id: string, patch: ChannelPatch, checked = false) =>
      withServers(s => s.emitter.editChannel(room, id, patch), checked),
    setOverwrite: (room: string, ch: string, subj: string, o: { allow: number; deny: number }) =>
      withServers(s => s.setOverwrite(room, ch, subj, o.allow, o.deny)),
    // Categories: a category's overwrites reach the channels that copy them.
    addChannelIn: (
      room: string,
      name: string,
      cat: string,
      kind: import('../server/types').PeerChannelKind = 'text'
    ) => withServers(s => s.addChannelIn(room, name, cat, { kind })),
    createCategory: (room: string, name: string) =>
      withServers(s => s.categories.createCategory(room, name)),
    editCategory: (room: string, id: string, patch: CategoryPatch) =>
      withServers(s => s.categories.editCategory(room, id, patch)),
    deleteCategory: (room: string, id: string) =>
      withServers(s => s.categories.deleteCategory(room, id)),
    // Separators of the channel list.
    createSeparator: (room: string, label: string, style: SeparatorStyle, cat: string | null) =>
      withServers(s => s.categories.createSeparator(room, label, style, cat)),
    editSeparator: (room: string, id: string, patch: SeparatorPatch) =>
      withServers(s => s.categories.editSeparator(room, id, patch)),
    deleteSeparator: (room: string, id: string) =>
      withServers(s => s.categories.deleteSeparator(room, id)),
    moveInList: (room: string, move: import('../../categories').SidebarMove) =>
      withServers(s => s.categories.moveInList(room, move)),
    placeChannel: (room: string, ch: string, cat: string | null) =>
      withServers(s => s.categories.placeChannel(room, ch, cat)),
    setCategoryOverwrite: (
      room: string,
      cat: string,
      subj: string,
      o: { allow: number; deny: number }
    ) => withServers(s => s.setCategoryOverwrite(room, cat, subj, o.allow, o.deny)),
    syncChannel: (room: string, ch: string) => withServers(s => s.categories.syncChannel(room, ch)),
    syncWidens: (room: string, ch: string) =>
      withServers(async s => s.categories.syncWidens(room, ch)),
    moderationLog: (room: string, before: number | null = null) =>
      withServers(s => s.modlog.moderationLog(room, before)),
    // Roles. Taking a role from someone is a removal: it waits for sync too.
    createRole: (room: string, role: { name: string; color: number | null; bits: number }) =>
      withServers(s => s.roles.createRole(room, role)),
    async moveRoles(room: string, moves: { role: string; pos: number }[]) {
      for (const m of moves)
        if ((await withServers(s => s.roles.moveRole(room, m.role, m.pos))) === null) return
    },
    editRole: (room: string, role: string, patch: RoleMetaPatch, checked = false) =>
      withServers(s => s.roles.editRole(room, role, patch), checked),
    // Display positions, one `role_meta` each (null follows the role's position).
    async showRoles(room: string, moves: { role: string; dpos: number | null }[]) {
      for (const m of moves)
        if ((await withServers(s => s.roles.editRole(room, m.role, { dpos: m.dpos }))) === null)
          return
    },
    setRoleBit: (room: string, role: string, bit: number, on: boolean) =>
      withServers(s => s.roles.setRoleBit(room, role, bit, on)),
    deleteRole: (room: string, role: string) => withServers(s => s.roles.deleteRole(room, role)),
    assignRole: (room: string, ik: string, role: string) =>
      withServers(s => s.roles.assignRole(room, ik, role)),
    revokeRole: (room: string, ik: string, role: string) =>
      withServers(s =>
        ik === useP2p.getState().me
          ? s.roles.revokeRole(room, ik, role)
          : s.moderate(room, { act: 'Take a role from', who: ik }, () =>
              s.roles.revokeRole(room, ik, role)
            )
      ),
    // Our own profile in a server, and what members may set in theirs.
    setRoomProfile: (room: string, intent: RoomExtras) =>
      tryServers(s => s.storage.setRoomProfile(room, intent)),
    profileLock: (room: string, ik: string): LockState =>
      state.servers?.roomLockOf(room, ik) ?? { locked: false },
    // Both answer why they failed (null when they worked or were cancelled), for the dialog
    // that shows it.
    setProfileMode: (room: string, mode: ProfilesMode) =>
      tryServers(s => s.storage.setProfileMode(room, mode)),
    resetProfile: (room: string, ik: string, fields: readonly ResetField[], secs: LockSecs) =>
      tryServers(s =>
        s.moderate(room, { act: 'Reset the server profile of', who: ik }, () =>
          s.storage.resetRoomProfile(room, ik, fields, secs)
        )
      ),
    unlockProfile: (room: string, ik: string) =>
      withServers(s =>
        s.moderate(room, { act: 'Unlock the server profile of', who: ik }, () =>
          s.storage.unlockRoomProfile(room, ik)
        )
      ),
    removeChannel: (room: string, id: string) =>
      withServers(s => s.emitter.editChannel(room, id, { gone: true })),
    // Moderation waits for sync: signed after a fresh heads exchange with a member, or
    // once Apply anyway is chosen.
    kick: (room: string, ik: string, reason?: string) =>
      withServers(s =>
        s.moderate(room, { act: 'Kick', who: ik }, () => s.roles.kick(room, ik, reason))
      ),
    withdraw: (room: string, ik: string) =>
      withServers(s =>
        s.moderate(room, { act: 'Withdraw the invite of', who: ik }, () => s.roles.kick(room, ik))
      ),
    ban: (
      room: string,
      ik: string,
      o: { wipe?: boolean; reason?: string; seconds?: number; purgeH?: number } = {}
    ) =>
      withServers(s =>
        s.moderate(room, { act: 'Ban', who: ik }, () =>
          s.ban(room, ik, o.reason, o.wipe === true, { seconds: o.seconds, purgeH: o.purgeH })
        )
      ),
    unban: (room: string, ik: string) =>
      withServers(s =>
        s.moderate(room, { act: 'Lift the ban of', who: ik }, () => s.roles.unban(room, ik))
      ),
    timeout: (room: string, ik: string, seconds: number, reason?: string) =>
      withServers(s =>
        s.moderate(room, { act: 'Time out', who: ik }, () =>
          s.roles.timeout(room, ik, seconds, reason)
        )
      ),
    untimeout: (room: string, ik: string) =>
      withServers(s =>
        s.moderate(room, { act: 'Remove the timeout of', who: ik }, () =>
          s.roles.timeout(room, ik, 0)
        )
      ),
    mayGiveAdmin: (room: string, ik: string, mask: bigint) =>
      state.servers?.mayGiveAdmin(room, ik, mask) ?? false,
    // Answers why it failed (null when it worked), for the dialog that shows it.
    setAdmin: (room: string, ik: string, admin: AdminFact | null) =>
      tryServers(s =>
        s.moderate(room, { act: 'Change the admin permissions of', who: ik }, () =>
          s.roles.setAdmin(room, ik, admin)
        )
      ),
    applyAnyway: (room: string, id: number) => state.servers?.moderation.applyAnyway(room, id),
    cancelMod: (room: string, id: number) => state.servers?.moderation.cancelMod(room, id),
    inviteAgain: (room: string, by: string) => withServers(s => s.moderation.inviteAgain(room, by)),
    dismissReached: (room: string, by: string) =>
      state.servers?.moderation.dismissReached(room, by),
    reapply: (room: string) =>
      withServers(s =>
        s.moderate(room, { act: 'Re-apply moderation actions' }, () => s.devices.reapplyAll(room))
      ),
    answerCoOwner: (key: string, yes: boolean) => state.servers?.emitter.answerCoOwner(key, yes),
    retryCarry: (room: string) => state.servers?.transfer.retryCarry(room),
    // Transfer by upgrade.
    async transfer(room: string, ik: string) {
      if (ik === useP2p.getState().me) {
        const ok = await withServers(s => s.transfer.transfer(room, ik).then(() => true))
        if (ok) p2pHost.toast('Server upgraded. Open the new copy to use what it adds.')
        return
      }
      const co = (useP2p.getState().servers[room]?.owners.length ?? 1) > 1
      p2pHost.toast(
        co
          ? 'Waiting for them to take it, and for every co-owner to approve…'
          : 'Waiting for them to take it…'
      )
      const ok = await withServers(s => s.transfer.transfer(room, ik).then(() => true))
      if (ok) p2pHost.toast('Transferred. Everyone moves to the new copy.')
    },
    answerTransfer: (key: string, yes: boolean) =>
      withServers(s => s.transfer.answerTransfer(key, yes)),
    successors: (room: string) => withServers(s => s.transfer.successors(room)),
    async followTo(room: string, g: WireV2) {
      await withServers(s => s.transfer.followTo(room, g))
      const next = state.servers?.views.view(room)?.next
      refreshServers()
      if (next) p2pServer.open(next)
    },
    newDevice: () => withServers(s => s.devices.newDevice()),

    // Pings on thread replies stay until their thread is read, unless they no longer count.
    markRead(room: string, ch: string) {
      const v = useP2p.getState().servers[room]
      const c = v?.chans[ch]
      if (!c || channelReadSkips(c, v.seq, threadsChecked.get(`${room}/${ch}`))) return
      if (!threadPings(c)) void state.servers?.markRead(room, ch)
      else void readChannel(room, ch)
    },

    markAllRead(room: string) {
      const chans = useP2p.getState().servers[room]?.chans ?? {}
      if (!state.servers && Object.values(chans).some(c => c.unread || c.pings))
        return p2pHost.toast(parts.calls.ELSEWHERE_TEXT)
      for (const ch of Object.keys(chans)) p2pServer.markRead(room, ch)
    },

    // What a code says (the server's name), for the join screen, without joining.
    peek: (code: string) => parseCode(code) ?? parseLink(code),
  }

  // Our devices in P2P servers: the list, a lost or stolen one, and recovery.
  const p2pDevices = {
    list: () => state.servers?.devices.myDevices() ?? [],
    linked: () => {
      const rooms = state.servers?.devices.myDevices() ?? []
      const devices = new Map(rooms.map(device => [device.dk, device]))
      for (const device of state.node?.ownDevices() ?? []) {
        if (!devices.has(device.dk)) devices.set(device.dk, { ...device, rooms: [] })
      }
      for (const dk of state.node?.lostDevices() ?? []) devices.delete(dk)
      return [...devices.values()]
    },
    current: () => {
      const a = state.node?.author()
      return a ? keyId(a.dk.pk) : null
    },
    preview: async (dk: string, t: number) =>
      (await withServers(s => s.devices.lostPreview(dk, t))) ?? [],
    async disown(dk: string, t: number) {
      const out = await withServers(s => s.devices.disownDevice(dk, t))
      if (out?.failed.length) p2pHost.toast(failedText(out.failed))
      else if (out?.late.length)
        p2pHost.toast(
          'Removed. Where it made the server, what it did stays; nothing it signs from now on counts.'
        )
      else if (out?.unsent) p2pHost.toast(unsentText(out.unsent))
      refreshServers()
    },
    async recover(keep: string[]) {
      const failed = await withServers(s => s.devices.recover(keep))
      if (failed?.length) p2pHost.toast(failedText(failed))
      refreshServers()
    },
  }

  // Servers where a device flow didn't go through, and why (the first reason).
  const failedText = (failed: { why: string }[]) =>
    `Not done in ${failed.length === 1 ? 'one server' : `${failed.length} servers`}: ${failed[0].why}`

  const hidePeerChannel = () => {
    const st = useP2p.getState()
    if (searchAccess !== null) {
      const access = allowedSearchChannels()
      if (access !== searchAccess) {
        searchGen++
        searchAccess = access
        useP2p.setState({
          search: {
            ...st.search,
            loading: false,
            next: null,
            hits: st.search.hits.filter(h => searchable(st, h.room, h.ch)),
          },
        })
      }
    }
    if (st.voice && !parts.viewing.peerVisible(st, st.voice.room, st.voice.ch))
      parts.calls.p2pVoice.leave()
    if (st.server?.ch && !parts.viewing.peerVisible(st, st.server.room, st.server.ch))
      void p2pServer.openChannel(null)
  }

  scope.onDispose(
    useP2p.subscribe((s, prev) => {
      if (s.servers !== prev.servers) hidePeerChannel()
      if (prev.server && !s.server) {
        cancelViewing()
        leaveVisit()
      }
    })
  )

  // Views can outlive a page read, including in another tab that doesn't run sync.
  // Revisit each displayed copy on its own deadline, even if storage is unavailable.
  const deadlines = deadlineList(time(), refreshVisible)
  function refreshVisible() {
    const s = useP2p.getState()
    const patch: Partial<P2pState> = {}
    deadlines.scan(keep => {
      const removed = new Set<string>()
      const live = (message: P2pMessage) => {
        if (keep(message.expiresAt)) return true
        removed.add(message.id)
        return false
      }
      if (s.chat) {
        const messages = s.chat.messages.filter(live)
        if (messages.length !== s.chat.messages.length) patch.chat = { ...s.chat, messages }
      }
      if (s.pins?.list) {
        const list = s.pins.list.filter(live)
        if (list.length !== s.pins.list.length) patch.pins = { ...s.pins, list }
      }
      const hits = s.search.hits.filter(h => live(h.m))
      if (hits.length !== s.search.hits.length) patch.search = { ...s.search, hits }
      if (s.thread) {
        const messages = s.thread.messages.filter(live)
        if ((s.thread.head && !live(s.thread.head)) || removed.has(s.thread.root)) {
          patch.thread = null
          if (s.panel === 'thread') patch.panel = null
        } else if (messages.length !== s.thread.messages.length) {
          patch.thread = { ...s.thread, messages }
        }
      }
      if (s.editing && removed.has(s.editing.id)) patch.editing = null
      if (s.replying && removed.has(s.replying.id)) patch.replying = null
    })
    if (Object.keys(patch).length) useP2p.setState(patch)
  }
  scope.onDispose(
    useP2p.subscribe((s, prev) => {
      if (
        s.chat?.messages !== prev.chat?.messages ||
        s.thread !== prev.thread ||
        s.pins?.list !== prev.pins?.list ||
        s.search.hits !== prev.search.hits
      )
        refreshVisible()
    })
  )
  scope.onDispose(deadlines.clear)
  scope.onReset(deadlines.clear)

  const banExpiry = new BanExpiry({
    now: () => time().now(),
    random: Math.random,
    setTimer: (fn, ms) => time().after(ms, fn),
    clearTimer: t => (t as Cancel)(),
    view: room => useP2p.getState().servers[room] ?? null,
    unban: (room, ik, end) =>
      void state.servers?.roles.unban(room, ik, undefined, end).catch(() => {}),
  })
  scope.onDispose(
    useP2p.subscribe((s, prev) => {
      if (s.servers !== prev.servers) banExpiry.sync(s.servers)
    })
  )
  scope.onDispose(() => banExpiry.stop())

  scope.onDispose(
    scope.owner.store.subscribe((s, prev) => {
      if (s.settings !== prev.settings && searchAccess !== null) hidePeerChannel()
    })
  )
  scope.onDispose(
    useViewing.subscribe((s, prev) => {
      if (s.revision !== prev.revision) hidePeerChannel()
    })
  )

  scope.onReset(() => {
    ++searchGen
    searchAccess = null
    for (const timer of serverTimers.values()) timer?.()
    serverTimers.clear()
    banExpiry.stop()
    lastChannel.clear()
    threadsChecked.clear()
  })
  return {
    readerView,
    readerThread,
    refreshServers,
    refreshServer,
    scheduleServer,
    loadChannel,
    loadThread,
    p2pThread,
    p2pSearch,
    readSlow,
    memberName,
    memberUser,
    profileName,
    serverScope,
    channelScope,
    serverArrived,
    withServers,
    threadsSig,
    channelReadSkips,
    p2pServer,
    scheduledStages: peerRoomEvents(
      scope,
      parts,
      (room, ch) => void p2pServer.open(room, ch),
      channelScope
    ),
    p2pDevices,
  }
}
