import { begin } from '../../command_log/capture'
import { p2pSiteChoices, siteChoices } from '../../features/switches'
import { P2pDm, P2pRoom } from '../../place/place'
import { ask, operation, sendTo } from '../../asks'
import { ops } from '../../api/gen'
import { publicPeerWake } from '../../api/public'
import { PeerWakeRoutes } from '../wake_routes'
import { PeerLetters } from '../letters/adapter'
import { accountBridge } from '../../letters/mixed_auth'
import { PeerProfilePosts } from '../profile_posts/adapter'
import { pictureGate } from '../picture_gate'
import { samePic, type P2pPic } from '../pictures'
import type { ReplyPreference } from '../../reply_preference'
import { pictureFactsReader } from './pictures'
import { persistently } from '../../own_loads'
import { BADGE_NOT_SPREAD } from './badge'
import { client } from '../../client/client'
import type { AccountSession } from '../../client/session'
import { instanceLabel } from '../../instance_label'
import { voiceUserLimitMax } from '../../instance_limits'
import { VOICE_CHANNEL_FULL } from '../../voice_capacity'
import { sessionStore, shareOrigin } from '../../instances'
import { probeAddress } from '../../ice'
import { keepAsker } from '../keep'
import { dbName, dmRootOf, P2pStore, type RoomRecord } from '../db'
import { dropSealed } from '../sealed_drop'
import { resumeEarlier } from '../seal_earlier'
import { replacing, resumeRekey } from '../device_rekey'
import { followSiteSeal, vaultOf } from '../sealed_db'
import { BadgeKeeper, Badges, ownBadgeView, peersCanCheck, readSlots } from '../badge'
import { fingerprint, keyId } from '../keys'
import type { AddResult } from '../contacts'
import {
  dmRoomId,
  Dms,
  loadAround,
  loadDmThread,
  loadDmThreadAround,
  loadMessages,
  loadPins,
} from '../dm'
import { expired } from '../disappear'
import { PingLog } from '../ping_log'
import { freeSpace, storageSpace } from '../files'
import { deviceKeys, pausesHidden } from '../../platform'
import { TabLeader, webLeaderDeps } from '../leader'
import { P2pNode, squatted, storedQuantum, type Visibility } from '../node'
import { PeerTransport } from '../transport'
import { PipeDialer, withPipes, type PipeSocket } from '../pipe'
import { hidesIp } from '../../relays'
import { Calls, type PendingCall } from '../calls'
import { RELAY_DENIED_TEXT } from '../voice'
import { e2eeSupported } from '../../sfu/e2ee'
import type { Outgoing } from '../server/types'
import { runtimeLimits } from '../user_limits'
import { LOCAL, type Local } from '../limits'
import type { P2pDialog } from './store'
import { inboxPublisher } from './reader_inbox'
import { publishViews, readerSnapshot, readerViews } from './reader'
import { readerPages, serveReaderPage, type ReaderPage, type ReaderQuery } from './reader_pages'
import type { IdentityScope, P2pParts } from './scope'
import { loaded } from '../../perms'
import { loaded as cryptoLoaded, ready as cryptoReady } from '../../crypto/load'
import { loadPermissionRules } from '../../perms_load'
import { loaded as coreLoaded, NO_P2P, ready as coreReady } from '../core_load'
import { unavailable } from '../../capabilities'
import { time } from '../../platform/time'
import { sleep } from '../../clock'

const RULES_UNAVAILABLE = unavailable(
  "P2P couldn't load its permission rules. Reload to try again."
)

// How long the signed leaves of an identity that is being removed get to reach a member of each
// server before its data is deleted anyway.
export const LEAVE_DELIVERY_MAX_MS = 5_000
// How long an identity that is being removed gets to come online in this tab, how much of that
// the members of its servers get to connect, and how long leaves that fail are tried again.
const RETIRE_START_MS = 15_000
const RETIRE_REACH_MS = 5_000
const RETIRE_RETRY_MS = 5_000
const RETIRE_POLL_MS = 100

const pause = (ms: number) => sleep(time(), ms)

export function createAccountPart(
  parts: Pick<
    P2pParts,
    | 'store'
    | 'badge'
    | 'bridge'
    | 'calls'
    | 'dms'
    | 'fx'
    | 'servers'
    | 'inbox'
    | 'viewing'
    | 'attachments'
    | 'rail'
    | 'scheduled'
  >,
  scope: IdentityScope
) {
  const state = parts.store
  const {
    useP2p,
    p2pHost,
    writeHome,
    initial,
    put,
    readAuto,
    readLetIn,
    readRuns,
    readRuleHide,
    readStatus,
    readHome,
    readOn,
    writeOn,
  } = state

  const pageVisibility: Visibility = {
    visible: () => typeof document === 'undefined' || document.visibilityState !== 'hidden',
    pauses: () => pausesHidden(),
    onChange: fn => {
      if (typeof globalThis.document?.addEventListener !== 'function') return () => {}
      document.addEventListener('visibilitychange', fn)
      return () => document.removeEventListener('visibilitychange', fn)
    },
  }

  // Leaving the page says goodbye to every contact, so they see us go offline at once. A page
  // restored from the back-forward cache starts again.
  if (
    typeof globalThis.window?.addEventListener === 'function' &&
    typeof globalThis.document?.addEventListener === 'function'
  ) {
    // Frames are sealed asynchronously and a page that unloads doesn't wait for that, so what
    // pagehide sends is best effort (a contact call's `end` usually doesn't get out). A voice
    // channel's leave goes out on beforeunload instead, while there is still time; a page that
    // stays after all says it is back as soon as it is used again.
    const events = new AbortController()
    scope.onDispose(() => events.abort())
    const options = { signal: events.signal }
    window.addEventListener('beforeunload', () => state.servers?.voice.goodbye(), options)
    const back = () => state.servers?.voice.back()
    window.addEventListener('pointerdown', back, { ...options, capture: true })
    window.addEventListener('keydown', back, { ...options, capture: true })
    document.addEventListener(
      'visibilitychange',
      () => {
        if (document.visibilityState === 'visible') back()
      },
      options
    )
    window.addEventListener(
      'pagehide',
      () => {
        // Session.close still sends what was queued first, when the page lives long enough.
        state.calls?.stop()
        state.servers?.voice.leave()
        state.node?.stop()
      },
      options
    )
    window.addEventListener(
      'pageshow',
      e => {
        if (e.persisted && state.node) void state.node.start()
      },
      options
    )
  }

  const owner = scope.owner
  const connection = () => owner.conn

  const homeLabel = () => instanceLabel(connection().info, connection().host)

  const dbFor = (username: string) => {
    const name = dbName(scope.dbHost(username), username)
    return scope.localId === 'main' ? name : `${name}~${scope.localId}`
  }

  // The node's view into the store; our own badge change is told to the reader tabs (`post`).
  const mirrorFrom = async (
    n: Pick<P2pNode, 'view' | 'paused' | 'myCard'>,
    post: (m: { badges: true }) => void
  ) => {
    const v = n.view()
    const badge = parts.badge.tellBadge(useP2p.getState().badge, ownBadgeView(v.badge), post)
    useP2p.setState({
      status: v.status,
      ik: v.ik,
      me: v.ik,
      name: v.name,
      pic: v.pic,
      replyPreference: v.replyPreference,
      fingerprint: fingerprint(v.ik),
      contacts: v.contacts,
      presence: v.presence,
      quantum: v.quantum,
      sas: v.sas,
      paused: n.paused,
      dropped: v.dropped,
      movedAt: v.movedAt,
      movingAt: v.movingAt,
      alertAt: v.alertAt,
      badge,
      elsewhere: false,
      error: v.status === 'squatted' ? squatted(homeLabel()) : null,
    })
    const card = await n.myCard().catch(() => null)
    if (state.node === n) useP2p.setState({ card })
  }

  const mirror = async () => {
    const n = state.node
    if (n) await mirrorFrom(n, m => state.data?.postMessage(m))
  }

  let activeWakes: PeerWakeRoutes | undefined
  let letters: PeerLetters | null = null
  let profilePosts: PeerProfilePosts | null = null
  const stopNode = () => {
    profilePosts?.stop()
    profilePosts = null
    letters?.stop()
    letters = null
    activeWakes?.dispose()
    activeWakes = undefined
    void parts.scheduled.stopScheduled()
    state.unwatch?.()
    put.unwatch(null)
    if (state.calls) {
      state.calls.stop()
      put.calls(null)
      state.data?.postMessage({ call: null })
    }
    if (useP2p.getState().call) useP2p.setState({ call: null, callQuiet: false })
    state.servers?.stop()
    if (useP2p.getState().voice) useP2p.setState({ voice: null })
    put.servers(null)
    state.pingLog?.stop()
    put.pingLog(null)
    state.keeper?.stop()
    put.keeper(null)
    state.badges?.stop()
    put.badges(null)
    state.dms?.stop()
    put.dms(null)
    state.node?.stop()
    put.node(null)
    state.store?.close()
    put.store(null)
    stopReader()
  }

  let publishing: ReturnType<typeof publishViews> | null = null
  const stopReader = () => {
    publishing?.stop()
    publishing = null
    state.reader?.pages?.follow(null)
    parts.inbox.clearHeld()
    state.reader?.store?.close()
    put.reader(null)
    state.data?.close()
    put.data(null)
  }

  const dataChannel = (username: string) =>
    (scope.options.leaderDeps ?? webLeaderDeps)().channel(`${dbFor(username)}:data`)

  const shutdown = () => {
    const l = state.leader
    put.leader(null)
    stopNode()
    scope.reset()
    void l?.stop()
  }

  // The view fields a node fills in; cleared when this tab hands P2P to another one.
  const nodeless = () => {
    const {
      account,
      enabled,
      home: h,
      dmList,
      dialog,
      chat,
      drafts,
      server,
      layout,
    } = useP2p.getState()
    return {
      ...initial,
      account,
      enabled,
      home: h,
      dmList,
      dialog,
      drafts,
      server,
      layout,
      chat: chat && { ...chat, messages: [], loading: true },
    }
  }

  const followSite = async (s: P2pStore) => {
    await followSiteSeal(s.sealing, owner.store.getState().settings.encryption_required)
    await noteSeal(s)
  }

  // What this device does with encrypted storage, for the settings and menus. Whether it can
  // keep a device key is asked only where sealing needs the key anyway.
  const noteSeal = async (s: P2pStore) => {
    const everything = s.sealing.everything
    const available = everything ? await s.sealing.available() : useP2p.getState().seal.available
    const durable = deviceKeys(vaultOf(s.sealing.stored)).durable()
    const sealedAny = s.sealing.sealedAny
    const rekey = await replacing(s)
    if (!s.closed)
      useP2p.setState({ seal: { everything, available, durable, sealedAny, replacing: rekey } })
  }

  const readContacts = async (s: P2pStore) => {
    const contacts = await s.contacts()
    return {
      contacts,
      quantum: await storedQuantum(
        s,
        contacts.map(c => c.ik)
      ),
    }
  }

  // A reader follows the holder's snapshots and patches. Keep the local read path for a
  // previous-version leader, a frozen tab or a browser with no BroadcastChannel.
  const read = async (username: string, live: () => boolean) => {
    const name = dbFor(username)
    let local: P2pStore | null = null
    let opening: Promise<P2pStore | null> | null = null
    let installed = false
    const current = (): boolean => live() && (!installed || state.reader?.open === open)
    // Even opening a sealed store initializes the vault. Keep a live reader
    // off IndexedDB until a local fallback or an explicit file read needs it.
    // Multiple pages can time out together when the holder goes to sleep.
    const open = async (): Promise<P2pStore | null> => {
      if (!current()) return null
      if (local) return local
      opening ??= P2pStore.open(name, () => {
        if (state.reader?.open === open) stopReader()
      })
        .then(store => {
          if (!current() || store?.closed) {
            store?.close()
            return null
          }
          return (local = store)
        })
        .catch(() => null)
        .finally(() => {
          opening = null
        })
      return opening
    }
    let pendingChannel: ReturnType<typeof dataChannel> = null
    let fallback: P2pStore | null = null
    try {
      const ch = (pendingChannel = dataChannel(username))
      // Loading the full self record would also clone the private signing
      // keys into the reader. A live holder already has the public view.
      const first = ch && (await readerSnapshot(ch))
      const s = (fallback = first ? null : await open())
      const self = s && (await s.self().catch(() => null))
      const me = first?.me ?? (self && keyId(self.ik.pk))
      if (!live() || s?.closed || !me) return
      stopReader()
      put.limits(state.identityLimits(username))
      const views = readerViews(useP2p, me, ch)
      const pages = readerPages(me, ch, (room, channel) =>
        parts.viewing.peerVisible(useP2p.getState(), room, channel)
      )
      put.reader({
        get store() {
          return local
        },
        open,
        me,
        pages,
      })
      installed = true
      let seeded: () => void = () => {}
      const snapshot = new Promise<void>(resolve => {
        seeded = resolve
      })
      let roomUpdates = Promise.resolve()
      if (ch) {
        const applyView = (update: unknown) => {
          if (!current()) return
          const before = useP2p.getState()
          if (!views.receive(update)) return
          if (pages.holder !== views.pageStream) parts.inbox.clearHeld()
          pages.follow(views.pageStream, views.inbox, views.links, views.details)
          seeded()
          const after = useP2p.getState()
          if (before.badges !== after.badges) parts.badge.watchBadges(after.badges)
          if (!pages.active || !before.reader) return
          const room = after.chat?.room
          if (
            room &&
            (before.rooms[room] !== after.rooms[room] ||
              before.servers[room] !== after.servers[room])
          )
            parts.calls.scheduleRefresh(room)
        }
        ch.onmessage = e => {
          if (!current()) return
          const msg = e.data as {
            viewsAvailable?: unknown
            view?: unknown
            page?: unknown
            room?: unknown
            call?: unknown
            badges?: unknown
            inbox?: unknown
            changed?: unknown
          } | null
          if (!msg || typeof msg !== 'object') return
          if (msg.viewsAvailable === me) return ch.postMessage({ ask: 'view', me })
          if (msg && 'page' in msg) return pages.receive(msg.page)
          if ('changed' in msg) {
            const ids = pages.changed(msg)
            if (ids) parts.inbox.heldTouched(ids)
            return
          }
          if ('view' in msg) {
            roomUpdates = roomUpdates.then(() => applyView(msg.view)).catch(() => {})
            return
          }
          if (msg && 'call' in msg)
            return useP2p.setState({ callElsewhere: parts.calls.elsewhereCall(msg.call) })
          if (msg && 'inbox' in msg) return useP2p.setState(st => ({ pingLog: st.pingLog + 1 }))
          if ('badges' in msg && !views.badges)
            return void open()
              .then(async db => {
                if (!db || !current() || views.badges) return
                const [slots, self] = await Promise.all([readSlots(db), db.self()])
                if (!current() || views.badges) return
                parts.badge.mirrorBadges(Object.fromEntries(slots))
                if (self) useP2p.setState({ badge: ownBadgeView(self.badge) })
              })
              .catch(() => {})
          const room = msg?.room
          if (typeof room !== 'string' || pages.active) return
          roomUpdates = roomUpdates
            .then(async () => {
              if (!current() || pages.active) return
              const db = await open()
              if (!db || !current() || pages.active) return
              if (views.live) {
                const { chat, pins, thread } = useP2p.getState()
                if (chat?.room !== room && pins?.room !== room && thread?.room !== room) return
              } else {
                const contacts = await readContacts(db)
                if (!current()) return
                useP2p.setState(contacts)
              }
              await parts.dms.refreshRoom(room)
            })
            .catch(() => {})
        }
        put.data(ch)
        ch.postMessage({ ask: 'call' })
        if (first) applyView(first)
        else {
          ch.postMessage({ ask: 'view', me })
          await Promise.race([snapshot, pause(200)])
        }
      }
      if (!current()) return
      if (!views.live && self && s) {
        // A late snapshot must win over the fallback reads.
        roomUpdates = roomUpdates.then(async () => {
          if (!current() || views.live) return
          const contacts = await readContacts(s)
          if (!current() || views.live) return
          useP2p.setState({ name: self.profile.name, ...contacts })
          await parts.dms.refreshRooms()
        })
        await roomUpdates
        if (!current()) return
      }
      useP2p.setState({
        reader: true,
        me,
        ik: me,
        fingerprint: fingerprint(me),
        ...(!views.badges && self ? { badge: ownBadgeView(self.badge) } : {}),
      })
      if (!views.badges && s) {
        const slots = await readSlots(s)
        if (!current()) return
        if (!views.badges) parts.badge.mirrorBadges(Object.fromEntries(slots))
      }
      useP2p.setState({ countsLoaded: {} })
      const chat = useP2p.getState().chat
      if (chat) await parts.dms.loadChat(chat.room, chat.peer)
    } catch {
      // The leader's copy is all there is; this tab just shows the notice.
    } finally {
      if (!installed) {
        pendingChannel?.close()
        fallback?.close()
      }
    }
  }

  // Runs P2P in this tab once it holds the account's lock; until then the tab shows a notice.
  // `create` is the name for a new identity, when one should be made: only the boot that first
  // runs a node here can make it, so a later turn of the lock never brings back an identity that
  // another tab deleted.
  // P2P decides through the shared permission rules, signs and hashes through the crypto module
  // and reads its records through the P2P module, so nothing starts before all three are loaded.
  const run = (username: string, create: string | null) => {
    if (loaded() && cryptoLoaded() && coreLoaded()) return start(username, create)
    const mine = state.gen
    const live = () => mine === state.gen && scope.current(username)
    useP2p.setState({ loading: true })
    void Promise.all([loadPermissionRules(), cryptoReady(), coreReady()]).then(
      () => {
        if (live()) start(username, create)
      },
      (e: unknown) => {
        const error = e instanceof Error && e.message === NO_P2P ? NO_P2P : RULES_UNAVAILABLE
        if (live()) useP2p.setState({ loading: false, error })
      }
    )
  }

  const start = (username: string, create: string | null) => {
    if (!scope.current(username)) return
    const mine = state.gen
    // Bumped on every resign, so a boot still in flight stops instead of starting a second node.
    let term = 0
    const intent = { create }
    const hooks = {
      lead: (): Promise<void> => {
        const t = ++term
        return mine === state.gen
          ? boot(
              username,
              intent,
              l,
              () => scope.current(username) && mine === state.gen && t === term
            )
          : Promise.resolve()
      },
      resign: async () => {
        term++
        if (mine !== state.gen || state.leader !== l) return
        await parts.scheduled.stopScheduled()
        if (mine !== state.gen || state.leader !== l) return
        stopNode()
        if (mine === state.gen) useP2p.setState(nodeless())
      },
      follow: () => {
        if (mine !== state.gen) return
        useP2p.setState({ ...nodeless(), elsewhere: true })
        void read(
          username,
          () => scope.current(username) && mine === state.gen && l.state !== 'leading'
        )
      },
    }
    const lim = runtimeLimits(state.identityLimits(username)).leader
    const l: TabLeader = new TabLeader(
      dbFor(username),
      hooks,
      (scope.options.leaderDeps ?? webLeaderDeps)(),
      lim
    )
    put.leader(l)
    useP2p.setState({ loading: true })
    l.start()
  }

  const readPictureFacts = pictureFactsReader()
  const ownFeatureChoices = () => p2pSiteChoices(siteChoices(owner.store.getState().settings))

  // What the P2P runtime of `username` starts with, besides the store and its parts: the account's
  // limits for each part, and this page's hooks.
  const startDeps = (username: string, lim: Readonly<Local> = state.identityLimits(username)) => {
    const rt = runtimeLimits(lim)
    return {
      account: scope.owner,
      limits: lim,
      transport: rt.transport,
      calls: rt.calls,
      badge: rt.badge,
      inbox: rt.inbox,
      node: { host: connection().host, visibility: pageVisibility, ...rt.node },
      dms: {
        ...rt.dms,
        attachments: () => !p2pHost.textOnly(),
        ownFeatureChoices,
        pictures: pictureGate(
          () => readPictureFacts(useP2p.getState()),
          h => parts.attachments.p2pFiles.pictureScopes(h)
        ),
        label: homeLabel,
        room: freeSpace,
        space: storageSpace,
        autoMax: () => readAuto(username).dm,
        autoDaily: () => readAuto(username).daily,
      },
      servers: {
        ...rt.servers,
        autoMax: () => readAuto(username).server,
        attachments: () => !p2pHost.textOnly(),
        ownFeatureChoices,
        letIn: () => readLetIn(username),
        automations: () => readRuns(username),
        askAutomations: (room: string, authors: string[]) => {
          if (useP2p.getState().dialog) return
          useP2p.setState({ dialog: { kind: 'automation_consent', room, authors } })
        },
        statusChoice: (room: string) => readStatus(username)[room] ?? 'default',
        appearsOffline: () => owner.store.getState().me?.appear_offline === true,
      },
    }
  }

  type StartDeps = ReturnType<typeof startDeps>

  // The account's node on its open store (null: no identity yet, and none to make).
  const openNode = (deps: StartDeps, s: P2pStore, create?: { name: string }) =>
    P2pNode.open(
      {
        ...deps.node,
        store: s,
        transport:
          scope.options.transport?.(deps.transport, deps.account) ??
          withPipes(
            new PeerTransport(deps.transport, undefined, undefined, deps.account, scope.localId),
            new PipeDialer(
              query => deps.account.conn.pipe(query) as unknown as PipeSocket,
              deps.transport
            ),
            parts.bridge.bridgePeers
          ),
      },
      create
    )

  // The rest of the account's P2P runtime on its store and node.
  const startParts = (
    deps: StartDeps,
    s: P2pStore,
    n: P2pNode,
    Servers: typeof import('../server').Servers
  ) => {
    const continueHistory = async (room: RoomRecord): Promise<boolean> => {
      const { continuePeerHistory } = await import('../../offline/peer_history')
      const app = deps.account.identities.get(scope.localId)
      return app?.store === s && state.node === n && continuePeerHistory(app, room)
    }
    const d: Dms = new Dms({
      ...deps.dms,
      continueHistory,
      node: n,
      store: s,
      onOwnMessage: peer => {
        void wakes.notify([peer]).catch(() => {})
      },
    })
    const { account } = deps
    const sv: import('../server').Servers = new Servers({
      ...deps.servers,
      continueHistory,
      node: n,
      store: s,
      dms: d,
      listPing: (room, ch) =>
        state.store === s && parts.viewing.peerVisible(useP2p.getState(), room, ch),
      onOwnMessage: (room, channel) => {
        void wakes.notifyRoom(advertised => sv.wakePeers(room, channel, advertised)).catch(() => {})
      },
      voiceUserLimitMax: () => voiceUserLimitMax(account.store.getState().instance),
      voiceFull: () => p2pHost.toast(VOICE_CHANNEL_FULL),
      titled: parts.bridge.bridgeTitle,
      roomEvents: (room, events) => p2pHost.roomEvents(room, events),
      audio: () => {
        const { muted, deafened } = account.store.getState().selfAudio
        return { muted, deafened }
      },
      sfuHost: () => {
        const info = account.conn.info
        const on = account.store.getState().settings.sfu === true
        return info?.sfu === true && on && e2eeSupported() ? info.host.toLowerCase() : null
      },
    })
    const accepted = () => {
      const peers = new Set(
        n
          .contactList()
          .filter(c => c.state === 'mutual' && !c.ignored)
          .map(c => c.ik)
      )
      for (const room of sv.serverRooms()) for (const ik of sv.wakePeers(room.id)) peers.add(ik)
      return peers
    }
    const wakes = new PeerWakeRoutes(
      account,
      n,
      s,
      accepted,
      {
        enroll: (device, body, signal) =>
          sendTo(account, operation(ops.accept_peer_wakes, { path: { device }, body, signal })),
        forget: async (device, target) => {
          await sendTo(account, operation(ops.end_peer_wakes, { path: { device, target } }))
        },
        nudge: async (origin, body, signal, apiPath) => {
          await publicPeerWake(origin, body, signal, apiPath).send()
        },
      },
      scope.localId
    )
    n.use(wakes)
    void parts.bridge.p2pBridge.refresh()
    const summaries = new Map<string, ReturnType<typeof sv.sumOf>>()
    sv.onChange(room => {
      const current = sv.sumOf(room)
      if (summaries.get(room) !== current) {
        summaries.set(room, current)
        wakes.refresh()
      }
    })
    const pingLog = new PingLog({
      store: s,
      dms: d,
      servers: sv,
      onWrite: parts.inbox.pingLogged,
      broadcast: () => state.data?.postMessage({ inbox: true }),
      limits: deps.inbox,
    })
    const claim = (
      kind: 'voice' | 'call',
      room: string,
      leave: () => void,
      valid: () => boolean
    ) => {
      const app = account.identities.get(scope.localId)
      if (!app) return Promise.resolve(null)
      return client.calls.request(
        { place: kind === 'voice' ? P2pRoom.open(app, room) : P2pDm.open(app, room) },
        leave,
        () => state.node === n && valid()
      )
    }
    sv.voice.consent = (hosts, ik) => account.relays.consent(hosts, ik)
    sv.voice.claim = (room, leave, valid) => claim('voice', room, leave, valid)
    const calls: Calls = new Calls({
      me: () => n.ik,
      sessions: ik => n.readySessions(ik),
      mutual: ik => n.contact(ik)?.state === 'mutual',
      roomOf: ik => dmRoomId(n.ik, ik),
      name: ik => parts.dms.contactName(ik),
      media: parts.calls.callRtc,
      plan: choice => account.relays.check(choice ?? account.relays.prefs.choice, scope.localId),
      hidesIp,
      consent: hosts => account.relays.consent(hosts),
      log: async (room, call) => {
        if (await s.room(room)) {
          const w = await d.writable(room)
          if (w) await d.logCall(w, call)
        }
      },
      missed: (room, m) => void parts.calls.noteMissed(s, room, m).catch(() => {}),
      busy: () => client.calls.current() !== null,
      muted: () => account.store.getState().selfAudio.muted,
      save: p => void s.setMeta(parts.calls.PENDING_CALL, p).catch(() => {}),
      notice: text => p2pHost.toast(text),
      claim: (room, leave, valid) => claim('call', room, leave, valid),
      limits: deps.calls,
    })
    const badges = new Badges({
      store: s,
      verify: parts.badge.checkBinding,
      contacts: () => n.contactList(),
      warn: (ik, other) => n.warnAccount(ik, other),
      limits: deps.badge,
    })
    const keeper = new BadgeKeeper({
      node: n,
      checkable: () =>
        peersCanCheck(shareOrigin(null, undefined, connection()), parts.badge.badgeLocal),
      label: homeLabel,
      request: (ik, ts, proof) =>
        sendTo(account, ask.call(ops.p2p_binding, { body: { ik, ts, proof } })),
      sub: parts.badge.accountSub,
      onIssued: () =>
        void persistently(time(), () => sv.storage.refreshBadge()).catch(() =>
          useP2p.setState({ badgeError: BADGE_NOT_SPREAD })
        ),
      limits: deps.badge,
    })
    return { dms: d, servers: sv, pingLog, calls, badges, keeper, wakes }
  }

  // Never waited on (keep.ts); asked again at a later start after a dismissed prompt.
  const keep = keepAsker(() => sessionStore)

  const storageManager = () => (typeof navigator === 'undefined' ? undefined : navigator.storage)

  // `intent.create` is cleared once a node runs, whichever tab made the identity.
  const boot = async (
    username: string,
    intent: { create: string | null },
    l: TabLeader,
    live: () => boolean
  ) => {
    useP2p.setState({ loading: true, elsewhere: false })
    try {
      const { Servers } = await import('../server')
      if (!live()) return
      // Only while P2P is on for the account here: a deletion turns it off before it starts.
      if (!readOn(username)) intent.create = null
      const { create } = intent
      const onBlocking = () => {
        // Another tab removed the data or upgraded the schema: start over from what is stored.
        if (state.store !== s || !s) return
        put.gen(state.gen + 1)
        shutdown()
        useP2p.setState({ loading: false })
        void p2pAccount(useP2p.getState().account)
      }
      const s =
        create !== null
          ? await P2pStore.create(dbFor(username), onBlocking)
          : await P2pStore.open(dbFor(username), onBlocking)
      if (!live()) return s?.close()
      if (s) {
        // Without the device key that sealed them, those rooms are taken from peers again.
        if (await s.sealing.lost()) await dropSealed(s.db)
        await followSite(s)
        void resumeEarlier(s, state.identityLimits(username).search)
        void resumeRekey(s, state.identityLimits(username).search)
          .catch(() => {})
          .then(() => noteSeal(s))
          .catch(() => {})
        const stopSite = owner.store.subscribe((now, was) => {
          if (s.closed) return stopSite()
          if (now.settings.encryption_required !== was.settings.encryption_required)
            void followSite(s)
          if (
            now.settings.asset_uploads !== was.settings.asset_uploads ||
            now.settings.p2p_attachments !== was.settings.p2p_attachments
          )
            profilePosts?.imagesChanged()
          if (
            now.settings.video !== was.settings.video ||
            now.settings.screen_share !== was.settings.screen_share ||
            now.settings.sfu !== was.settings.sfu ||
            now.instance?.sfu !== was.instance?.sfu ||
            now.instance?.host !== was.instance?.host
          )
            parts.calls.refreshMedia()
          if (now.me?.appear_offline !== was.me?.appear_offline) state.servers?.statusChanged()
          if (!now.settings.typing && was.settings.typing) {
            state.dms?.clearTyping()
            state.servers?.gossip.clearClosedTyping()
          }
        })
      }
      const deps = startDeps(username)
      const n = s && (await openNode(deps, s, create !== null ? { name: create } : undefined))
      if (n) intent.create = null
      if (!live()) {
        n?.stop()
        return s?.close()
      }
      // No identity here: none was made, or another tab deleted it.
      if (!s || !n) {
        s?.close()
        writeOn(username, false)
        if (state.leader === l) put.leader(null)
        void l.stop()
        useP2p.setState({ ...initial, account: username, ruleHide: readRuleHide(username) })
        return
      }
      put.store(s)
      put.node(n)
      put.limits(deps.limits)
      stopReader()
      const {
        dms: d,
        servers: sv,
        pingLog: pl,
        calls: c,
        badges: bs,
        keeper: k,
        wakes,
      } = startParts(deps, s, n, Servers)
      activeWakes = wakes
      profilePosts = new PeerProfilePosts({
        node: n,
        store: s,
        enabled: deps.dms.attachments,
        files: deps.limits.files,
        current: () => state.node === n && scope.current(username),
        follow: deps.limits.follow,
      })
      letters = new PeerLetters({
        node: n,
        store: s,
        mixed: accountBridge(deps.account, username),
        current: () => state.node === n && scope.current(username),
        perMinute: deps.limits.sync.pushPerMin,
        files: {
          dms: d,
          enabled: deps.dms.attachments,
          keepDetails: () => p2pHost.keepsPhotoDetails(),
          autoMax: deps.dms.autoMax,
        },
      })
      put.dms(d)
      put.servers(sv)
      sv.voice.media = parts.calls.callRtc
      sv.voice.holdMuted = () => {
        if (state.servers !== sv || !scope.current(username)) return
        const audio = owner.store.getState().selfAudio
        if (!audio.muted)
          owner.store.setState({ selfAudio: { ...audio, muted: true, restoreMute: true } })
      }
      parts.calls.callRtc.heardMuted = ik => sv.voice.heardMuted(ik)
      sv.voice.denied = ik => {
        const at = sv.voice.current()
        p2pHost.toast(RELAY_DENIED_TEXT, at ? parts.servers.memberName(at.room, ik) : 'a member')
      }
      sv.voice.onChange(() => {
        const cur = sv.voice.current()
        const was = useP2p.getState().voice
        if (cur?.room !== was?.room || cur?.ch !== was?.ch) useP2p.setState({ voice: cur })
        else if (cur) p2pHost.micChanged()
      })
      put.pingLog(pl)
      sv.onChange(room => {
        state.data?.postMessage({ room })
        parts.servers.scheduleServer(room)
        const shown = sv.notices.noticesOf(room)
        const previous = useP2p.getState().onlyYou[room]
        if (previous === shown || state.servers !== sv) return
        const peer = owner.identities.get(scope.localId)
        if (peer && peer.useP2p === useP2p) {
          const server = useP2p.getState().servers[room]?.name ?? 'Room'
          for (const n of shown) {
            if (previous?.some(old => old.id === n.id)) continue
            begin(owner, () => ({
              kind: 'notice',
              peer,
              notice: {
                kind: 'automation',
                server,
                channel_id: null,
                text: n.text,
                spans: n.spans,
              },
            }))?.('info')
          }
        }
        useP2p.setState(s => ({ onlyYou: { ...s.onlyYou, [room]: shown } }))
      })
      sv.onArrive(a => {
        if (state.servers !== sv) return
        parts.fx.arrived(a.rec, a.via)
        if (a.rec.disappearAt === undefined && (a.ping || a.groups)) {
          pl.committed()
          if (a.ping) owner.mailbox.peer(scope.localId, a.rec.id)
        }
        parts.servers.serverArrived(a)
      })
      const changed = (targets: string[]) => {
        if (state.node !== n) return
        publishing?.changed(targets)
        parts.inbox.heldTouched(targets)
      }
      sv.onAimed(changed)
      sv.onTyping(room => parts.servers.scheduleServer(room))
      put.calls(c)
      n.use({
        attach: x => c.attach(x),
        ready: x => c.ready(x),
        keep: x => c.keeps(x),
        awake: () => c.awake() || sv.voice.current() !== null,
      })
      put.badges(bs)
      n.onBinding((ik, token) => bs.offer(ik, token))
      bs.onChange(() => {
        state.data?.postMessage({ badges: true })
        parts.badge.scheduleBadges()
      })
      put.keeper(k)
      c.onChange(() => parts.calls.publishCall(c))
      c.onRing(v => parts.calls.ringing(v))
      d.blobs.onChange(h => parts.attachments.scheduleFile(h))
      put.data(dataChannel(username))
      if (state.data) {
        const channel = state.data
        const publisher = publishViews(useP2p, channel, n.ik)
        publishing = publisher
        const inbox = inboxPublisher(parts.inbox.p2pPings, parts.inbox.p2pPings.visible)
        const loadPage = async (q: ReaderQuery): Promise<ReaderPage | null> => {
          const { room, ch, kind, opts } = q
          const st = useP2p.getState()
          if (!st.countsLoaded || st.reader || st.me !== n.ik) return null
          const peer = st.rooms[room]?.peer
          const visible = () =>
            ch
              ? parts.viewing.peerVisible(useP2p.getState(), room, ch)
              : !!peer &&
                useP2p.getState().rooms[room]?.peer === peer &&
                dmRoomId(n.ik, peer) === room
          if (!visible()) return null
          const limits = state.limits
          if (kind === 'threads') {
            const threads = await parts.servers.p2pThread.list({ room, ch: ch ?? null })
            return visible() ? { threads, messages: [], more: false } : null
          }
          if (kind === 'unread') {
            const r = await s.firstMessageAfter(room, q.seq, n.ik, ch)
            return r && visible() && !expired(r, time().now())
              ? { messages: [], more: false, unread: { id: r.id, ts: r.effTs } }
              : null
          }
          if (kind === 'around') {
            const rec = await s.event(q.id)
            if (!rec || rec.room !== room || rec.chan !== ch || expired(rec, time().now()))
              return null
            const root = ch
              ? await sv.messages.threadOf(q.id)
              : await dmRootOf(rec, id => s.event(id))
            if (!root) {
              const page = ch
                ? await sv.views.loadAround(room, ch, q.id)
                : await loadAround(s.db, room, n.ik, peer, q.id, limits)
              return visible() ? page : null
            }
            const head = await s.event(root)
            if (!head || head.room !== room || head.chan !== ch || expired(head, time().now()))
              return null
            const page = ch
              ? await sv.views.loadThreadAround(room, root, q.id)
              : await loadDmThreadAround(s.db, room, root, n.ik, peer, q.id, limits)
            return page && visible() ? { ...page, thread: root } : null
          }
          if (ch) {
            if (kind === 'thread' && (await s.event(q.root))?.chan !== ch) return null
            const page =
              kind === 'thread'
                ? await sv.loadThread(room, q.root, opts)
                : kind === 'pins'
                  ? { messages: await sv.views.loadPins(room, ch), more: false }
                  : await sv.loadChannel(room, ch, opts)
            return visible() ? page : null
          }
          if (kind === 'thread') {
            const event = await s.event(q.root)
            if (!event || expired(event, time().now())) return null
            return loadDmThread(s.db, room, q.root, n.ik, peer, opts, limits)
          }
          if (kind === 'pins')
            return { messages: await loadPins(s.db, room, n.ik, peer, limits), more: false }
          const page = await loadMessages(s.db, room, n.ik, peer, opts, limits)
          const missed = parts.calls.readMissed(await s.meta(parts.calls.missedKey(room)))
          return { ...page, missed }
        }
        channel.onmessage = e => {
          if (state.calls !== c) return
          const msg = e.data as { ask?: unknown; me?: unknown; id?: unknown } | null
          if (msg?.ask === 'call') parts.calls.publishCall(c)
          if (msg?.ask === 'snapshot' && typeof msg.id === 'string') publisher.request(msg.id)
          if (msg?.ask === 'view' && msg.me === n.ik) publishing?.request()
          if (msg?.ask === 'page')
            void serveReaderPage(
              msg,
              n.ik,
              publisher.stream,
              channel,
              loadPage,
              () => publishing === publisher && state.node === n,
              inbox,
              parts.inbox.serveLink,
              async ({ h, size }) => {
                const rec = await s.db.get('blobs', h)
                return rec?.done && rec.h === h && rec.size === size
                  ? { h, size, done: true, own: rec.own, type: rec.type }
                  : null
              }
            )
        }
      }
      d.onChange(room => {
        state.data?.postMessage({ room })
        parts.calls.scheduleRefresh(room)
      })
      d.onArrive(a => {
        if (state.dms !== d) return
        parts.fx.arrived(a.rec, a.via)
        if (a.ping) {
          pl.committed()
          owner.mailbox.peer(scope.localId, a.rec.id)
        }
        parts.dms.arrived(a)
      })
      d.onAimed(changed)
      void d.recheckOutbox().catch(() => {})
      void d.expireDue().catch(() => {})
      void s
        .meta<PendingCall>(parts.calls.PENDING_CALL)
        .then(p => c.recover(p && typeof p === 'object' && typeof p.id === 'string' ? p : null))
        .catch(() => {})
      put.unwatch(n.onChange(() => void mirror()))
      useP2p.setState({ enabled: true, loading: false, reader: false, me: n.ik })
      await mirror()
      if (state.node !== n) return
      await bs.start()
      if (state.node !== n) return
      parts.badge.mirrorBadges(bs.all())
      if (state.node !== n) return
      await d.start()
      if (state.node !== n) return
      await sv.start()
      if (state.node !== n) return
      wakes.start()
      await parts.dms.refreshRooms()
      if (!live() || state.node !== n) return
      parts.servers.refreshServers()
      useP2p.setState({ countsLoaded: {} })
      const chat = useP2p.getState().chat
      if (chat) await parts.dms.loadChat(chat.room, chat.peer)
      // The instance's PeerJS address, on a first visit (later ones keep it).
      if (!connection().info) await owner.discovery.settled(LOCAL.misc.infoWaitMs)
      if (state.node !== n) return
      await n.start()
      if (state.node !== n) return
      k.start()
      await parts.scheduled.startScheduled(s, n.ik, () => state.node === n).catch(() => {})
      if (state.node !== n) return
      void d.blobs.resume(parts.attachments.p2pFiles.reconcilePictures).catch(() => {})
      void checkAddress(n, deps.account).catch(() => {})
      void keep(storageManager())
    } catch {
      if (live())
        useP2p.setState({ loading: false, error: "Couldn't open P2P storage in this browser" })
    }
  }

  // Relay only hides the address on purpose, and connects through the relay.
  const checkAddress = async (n: P2pNode, account: AccountSession) => {
    const { iceServers, iceTransportPolicy } = account.relays.autoConfig(scope.localId)
    if (iceTransportPolicy === 'relay') return
    const seen = await probeAddress({ iceServers })
    if (state.node === n) useP2p.setState({ addressHidden: seen === 'hidden' })
  }

  // Stop the transport and invalidate pending node opens. This app is pinned to one
  // account lifetime, so its drafts can stay in memory until reactivation or signout.
  const park = () => {
    if (!scope.current()) return
    put.gen(state.gen + 1)
    shutdown()
    useP2p.setState({ ...initial, drafts: useP2p.getState().drafts })
  }

  // Called on every sign in and out (null): one node per account, none for guests.
  const p2pAccount = async (username: string | null) => {
    if (scope.disposed || (username !== null && !scope.current(username))) return
    const cur = useP2p.getState()
    if (
      username !== null &&
      cur.account === username &&
      (state.node || state.leader || cur.loading)
    )
      return
    put.gen(state.gen + 1)
    shutdown()
    const was = useP2p.getState()
    const keepHome =
      username !== null && ((was.account === username && was.home) || readHome(username))
    useP2p.setState({
      ...initial,
      account: username,
      drafts: username === null ? initial.drafts : was.drafts,
      home: keepHome,
      layout: parts.rail.readLayout(username),
      ruleHide: readRuleHide(username),
    })
    if (username === null || !readOn(username)) return
    useP2p.setState({ enabled: true })
    run(username, null)
  }

  const withNode = async <T>(fn: (n: P2pNode) => Promise<T>): Promise<T | null> => {
    const n = state.node
    if (!n || !scope.current()) return null
    try {
      return await fn(n)
    } catch (e) {
      if (state.node === n && scope.current())
        useP2p.setState({ error: e instanceof Error ? e.message : String(e) })
      return null
    }
  }

  // This tab runs the identity's node and it is online.
  const onlineHere = () => !!state.servers && state.node?.status === 'online'

  const p2p = {
    profilePosts: () => (scope.current() ? profilePosts : null),
    letters: () => (scope.current() ? letters : null),
    // The limits P2P started with in this tab (the defaults before it starts).
    limits: () => state.limits,

    // `name` is shown to contacts; empty means "P2P user", never the account name.
    async enable(name = '') {
      const username = useP2p.getState().account
      if (!username || !scope.current(username) || state.node || state.leader) return
      writeOn(username, true)
      useP2p.setState({ enabled: true, error: null })
      void keep(storageManager())
      run(username, name)
      void p2p.refreshStorage()
    },

    // Whether this browser holds P2P data of `username`.
    hasData: (username: string) => scope.current(username) && readOn(username),

    // Deletes the identity, contacts and everything else P2P from this browser, also while the
    // instance has P2P off and nothing runs. False when it failed.
    async removeData(username = useP2p.getState().account): Promise<boolean> {
      const { account: running, me, ik } = useP2p.getState()
      if (!username || !scope.current(username) || (running !== null && running !== username))
        return false
      void activeWakes?.withdraw(true).catch(() => {})
      const name = dbFor(username)
      const mine = state.gen + 1
      const live = () => mine === state.gen && scope.current(username) && name === dbFor(username)
      put.gen(mine)
      shutdown()
      if (!live()) return false
      writeOn(username, false)
      let ok = true
      try {
        await owner.identities.removeStorage(username, scope.localId, name, me ?? ik)
      } catch {
        ok = false
        // While P2P is off the flag is what offers removing the data again; while on, it would
        // start the identity again on the next load.
        if (running === null && live()) writeOn(username, true)
      }
      if (!live()) return ok
      const error = ok ? null : "Couldn't remove P2P data"
      if (useP2p.getState().account === username)
        useP2p.setState({
          ...initial,
          account: username,
          layout: parts.rail.readLayout(username),
          ruleHide: readRuleHide(username),
          error,
        })
      else if (error) useP2p.setState({ error })
      if (ok) owner.identities.dataRemoved(username, scope.localId)
      return ok
    },

    // Runs this identity in this tab, for steps that sign with it: a parked identity starts here
    // and one that another tab runs moves here. Then each server it can leave gets a moment to
    // link to a member, told by the servers' changes. False when it is not online here within
    // `ms`.
    async runHere(username: string, ms = RETIRE_START_MS): Promise<boolean> {
      const until = time().now() + ms
      while (!onlineHere()) {
        if (!scope.current(username) || !readOn(username) || time().now() >= until) return false
        const l = state.leader
        if (!l) await p2pAccount(username)
        else if (l.state === 'waiting') l.takeOver()
        await pause(RETIRE_POLL_MS)
      }
      const sv = state.servers!
      const n = state.node!
      const unreached = () => sv.devices.joinedRooms().some(room => !sv.views.online(room))
      await new Promise<void>(resolve => {
        const done = () => {
          off()
          stopped()
          bound()
          resolve()
        }
        const check = () => {
          if (state.servers !== sv || !unreached()) done()
        }
        const off = sv.onChange(check)
        const stopped = n.onChange(check)
        const bound = time().after(
          Math.max(0, Math.min(until, time().now() + RETIRE_REACH_MS) - time().now()),
          done
        )
        if (!unreached()) done()
      })
      return onlineHere()
    },

    // Leaves every P2P server of this identity with a signed leave, then deletes the identity,
    // its device key and everything else P2P from this browser once a member of each server has
    // the leave (or `LEAVE_DELIVERY_MAX_MS` passed). The identity has to be online in this tab
    // (`runHere`). False when the data stayed: it is not, or a server was not left.
    async retire(username = useP2p.getState().account): Promise<boolean> {
      const sv = state.servers
      if (!username || !scope.current(username) || !sv || !onlineHere()) return false
      const until = time().now() + RETIRE_RETRY_MS
      const leaves: Outgoing[] = []
      const pass = async () => {
        const done = await sv.roles.retire().catch(() => null)
        leaves.push(...(done?.leaves ?? []))
        return done?.kept ?? null
      }
      let kept = await pass()
      while (kept?.length !== 0 && state.servers === sv && time().now() < until) {
        await pause(RETIRE_POLL_MS)
        kept = await pass()
      }
      if (kept?.length !== 0 || state.servers !== sv) return false
      await sv.delivered(leaves, LEAVE_DELIVERY_MAX_MS)
      if (state.servers !== sv) return false
      return p2p.removeData(username)
    },

    setPaused: (on: boolean) => withNode(n => n.setPaused(on)),
    retry: () => withNode(n => n.retry()),
    dismissAddress: () => useP2p.setState({ addressHidden: false }),
    addContact: (text: string, intro = ''): Promise<AddResult | null> =>
      withNode(n => n.addContact(text, intro)),
    readCard: (text: string) => withNode(n => n.readCard(text)),
    accept: (ik: string) => withNode(n => n.accept(ik)),
    ignore: (ik: string) => withNode(n => n.ignore(ik)),
    block: (ik: string) => withNode(n => n.block(ik)),
    remove: (ik: string) => withNode(n => n.remove(ik)),
    rename: (ik: string, name: string) => withNode(n => n.rename(ik, name)),
    markVerified: (ik: string) => withNode(n => n.markVerified(ik)),
    verifyCode: (ik: string) => state.node?.verifyCodeFor(ik) ?? null,
    scanVerify: (ik: string, text: string) => withNode(n => n.scanVerifyCode(ik, text)),
    sasStart: (ik: string) => state.node?.sasStart(ik),
    sasAccept: () => state.node?.sasAccept(),
    sasConfirm: () => state.node?.sasConfirm(),
    sasCancel: () => state.node?.sasCancel(),
    sasDismiss: () => state.node?.sasDismiss(),
    setName: (name: string) => withNode(n => n.setName(name)),
    setPic: async (pic: P2pPic | null) => {
      const n = state.node
      if (!n || !scope.current()) return 'P2P is not running on this device'
      await n.setPic(pic)
      if (!samePic(n.pic, pic)) return 'Could not change the picture'
      state.servers?.refreshProfiles()
      return null
    },
    // How this identity asks to be answered: told to its contacts, and written into the profile
    // of every server it is in.
    async setReplyPreference(asked: ReplyPreference | null) {
      await withNode(n => n.setReplyPreference(asked))
      state.servers?.refreshProfiles()
    },
    async resetIdentity() {
      await withNode(n => n.resetIdentity())
      void state.keeper?.refresh().catch(() => {})
    },
    resumeSending: () => withNode(n => n.resumeSending()),
    clearAlert: () => withNode(n => n.clearAlert()),
    clearDropped: () => withNode(n => n.clearDropped()),
    // Moves P2P from the tab that runs it to this one.
    useHere: () => state.leader?.takeOver(),

    // A conversation open beside the DM list closes, so the P2P home opens on its contacts.
    openHome: () => {
      writeHome(useP2p.getState().account)
      useP2p.setState(st => {
        const drop = st.dmList || Boolean(st.chat?.ch)
        return {
          home: true,
          dmList: false,
          server: null,
          chat: drop ? null : st.chat,
          pins: drop ? null : st.pins,
          ...(st.dmList ? { editing: null, replying: null } : {}),
          panel: null,
          thread: null,
        }
      })
    },
    // A conversation open beside the DM list closes with it.
    closeHome: () => {
      writeHome(null)
      const { server, dmList } = useP2p.getState()
      if (server) parts.servers.p2pServer.close()
      useP2p.setState({
        home: false,
        dmList: false,
        ...(dmList ? { chat: null, pins: null, threads: null, editing: null, replying: null } : {}),
      })
    },
    // The P2P home on its contacts, where the message requests are.
    openRequests: () => {
      p2p.openHome()
      useP2p.setState({ chat: null, pins: null, threads: null, editing: null, replying: null })
    },
    clearError: () => useP2p.setState({ error: null }),
    openDialog: (dialog: P2pDialog) => useP2p.setState({ dialog }),
    closeDialog: () => useP2p.setState({ dialog: null }),

    async refreshStorage() {
      try {
        const e = await navigator.storage?.estimate?.()
        if (e) useP2p.setState({ storage: { usage: e.usage ?? 0, quota: e.quota ?? 0 } })
      } catch {
        useP2p.setState({ storage: null })
      }
    },
  }

  return {
    dbFor,
    mirrorFrom,
    stopNode,
    run,
    startDeps,
    openNode,
    startParts,
    boot,
    p2pAccount,
    park,
    p2p,
  }
}
