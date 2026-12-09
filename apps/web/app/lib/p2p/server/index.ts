import type { PingRec } from '../inbox'
import { countWithPings } from '../ping_records'
import { resumeSeal, stopSeals } from './seals'
import { claimedId2 } from '../event_v2'
import type { PollReq } from '../../api/gen'
import type { PollAction } from '../polls'
import type { SenderPreview } from '../sender_previews'
import * as subscriptions from './channel_subscriptions'
import { callMediaChoices } from '../../features/switches'
import { registeredSwitches } from '../../features/parts'
import { placePresence } from '../../place_presence'
import type { RichEmbed } from '../../types'
import { knownRules, type AdminFact } from '../acl/rules'
import { emptySummary, type SumDelta, type Summary } from '../acl/summary'
import type { Carried, PackedRec, Plan } from '../acl_room'
import { aimedAt, capped, refitFull, type DevChain, type Inserted, type StoreLimits } from '../dag'
import type { EventRecord, IdentRecord, P2pDatabase, RoomRecord } from '../db'
import type { PageOpts } from '../jump'
import type { Attachment, Fwd } from '../content'
import type { CheckedWire, Wire } from '../event_v1'
import { FollowDelivery } from './follow_delivery'
import type { CheckedWire2, WireV2 } from '../event_v2'
import { CANT_TEXT, cutOut, TOO_OFTEN_TEXT, type Reached } from '../flows'
import type { Message } from '../frames'
import { Gossip, type LinkKind } from '../gossip'
import { cleanName, keyId, verifyProfile, liveCerts, type Cert, type Profile } from '../keys'
import { identityReplies, type PlaceProfile, type RoomExtras } from '../../profile_fields'
import type { ReplyPreference } from '../../reply_preference'
import {
  nextLockEnd,
  roomLock,
  shownRoomProfile,
  type LockSecs,
  type LockState,
  type ResetField,
} from '../../profile_reset'
import type { ProfilesMode, SeparatorStyle } from '../../types'
import { mergeCerts, mergeRevocations, displayName } from '../contacts'
import { LOCAL, type Local } from '../limits'
import { RateWindow, clip } from '../rate'
import { LocalHost, type AclHost, type WorkerLike } from '../resolve_host'
import { WorkerPool } from '../worker_pool'
import { realClock, type Clock, type Session } from '../session'
import {
  can,
  channelPermsOf,
  memberOf,
  membershipOf,
  membersOf,
  MOD_BITS,
  mayGiveAdmin,
  P,
  type HistoryVis,
  type SystemContent,
} from '../state'
import { Sync, type Check, type InsertBatch, type Link, type Walked } from '../sync'
import { rebuildStep } from '../search'
import { Voice } from '../voice'
import { dmRoomId, type P2pMessage } from '../dm'
import { bindModule, type ServerCtx } from './context'
import type { AboutChange } from '../../server_about'
import type { P2pMemberListChange } from '../../member_list'
import type { RoomColorsChange } from '../../server_colors'
import type { FeatureChoices } from '../../features/state'
import type { JoinMode } from '../../join_modes'
import {
  BAD_CODE,
  LEGACY_TEXT,
  UPDATE_TEXT,
  ServerError,
  webLocks,
  type ServerArrival,
  type SearchQuery,
  type ServerView,
  type Redeemer,
  type ServerDeps,
  type EmitOpts,
  type Migrated,
  type LostRoom,
  type ChannelPatch,
  type Outgoing,
} from './types'
import { type Rt, type RtParts, syncPart, viewPart } from './rt'
import { stopTimers } from './disappear'
import * as views from './views'
import * as memory from './memory_runs'
import * as tickets from './ticket_ops'
import * as commandRuns from './command_runs'
import * as search from './search'
import * as messages from './messages'
import * as transfer from './transfer'
import * as codes from './codes'
import * as reports from './reports'
import * as admission from './admission'
import * as runner from './runner'
import * as notices from './notices'
import * as checkpoints from './checkpoints'
import * as presses from './press_runs'
import * as runLog from './run_log'
import type { AutoEvent } from '../../automation'
import { runSlots, tryDoc } from './triggers'
import { undoDue } from './undo_runs'
import type { ReportStatus } from '../../reports'
import type { RoomPause } from '../../invite_rules'
import * as devices from './devices'
import * as loader from './load'
import * as storage from './storage'
import * as receive from './receive'
import type { Arrivals } from './receive'
import * as serve from './serve'
import * as docs from './docs'
import { SWEEP_MS } from '../file_expiry'
import * as hooks from './hooks'
import type { VisitorsChange } from '../visitors'
import * as outHooks from './out_hooks'
import * as frames from './room_frames'
import * as guestMods from './guest_mods'
import type { FrameChange } from '../room_frames'
import * as emitter from './emit'
import * as roles from './roles'
import * as modlog from './modlog'
import * as categories from './categories'
import * as sealing from './sealing'
import * as moderation from './moderation'
import * as purges from './purges'
import type { PurgeReq } from '../purge'
import { time } from '../../platform/time'
import { sleep } from '../../clock'

export {
  SERVER,
  CODE_PREFIX,
  codeTtls,
  NEEDS_INVITER,
  NOBODY_ONLINE,
  BAD_CODE,
  REDEEM_TEXT,
  LEGACY_TEXT,
  UPDATE_TEXT,
  SYNC_TEXT,
  OLD_GONE_TEXT,
  ServerError,
  SlowModeError,
  encodeCode,
  parseCode,
  encodeLink,
  parseLink,
  LINK_PREFIX,
  CLOSED_TEXT,
  codeHash,
  newShortId,
  EVERYONE_BITS,
  THREAD_ROOT_TEXT,
  PIN_TEXT,
  PIN_THREAD_TEXT,
  NO_ROOM_TEXT,
  newRolePos,
} from './types'
export type {
  InviteCode,
  RoomLink,
  LetIn,
  ServerArrival,
  SearchQuery,
  SearchHit,
  MemberView,
  RoleView,
  CategoryView,
  ChannelView,
  SeparatorView,
  ModView,
  ReachedView,
  ServerView,
  ServerDeps,
  ServerLimits,
  Migrated,
  LostRoom,
  ChannelPatch,
} from './types'

export { CANT_TEXT, TOO_OFTEN_TEXT }

// The facade as its modules see it (server/context.ts).
const ctx = (s: Servers) => s as unknown as ServerCtx

export class Servers {
  private followDelivery: FollowDelivery
  readonly sync: Sync
  readonly gossip: Gossip
  readonly voice: Voice
  private clock: Clock
  private rts = new Map<string, RtParts>()
  private idents = new Map<string, IdentRecord>()
  private rooms = new Map<string, RoomRecord>()
  // When the rooms' files were last looked over for ones past their time.
  private filesSweptAt = -Infinity
  private changeFns = new Set<(room: string) => void>()
  private deliveredFns = new Set<() => void>()
  private arriveFns = new Set<(a: ServerArrival) => void>()
  private aimedFns = new Set<(targets: string[]) => void>()
  private redeems = new WeakMap<Session, number>()
  private waiters = new Map<string, (m: Message) => void>()
  private typingFns = new Set<(room: string) => void>()
  private host: AclHost
  private devLocks = new Map<string, Promise<unknown>>()
  // Contacts we agreed to be listed as co-owner by, for a server they are creating, and those who
  // asked and wait for an answer.
  private coAsks = new Map<
    string,
    { from: string; name: string; room: string; g: Record<string, unknown>; s: Session }
  >()
  // When we last vouched for an invite by each inviter.
  private vouchedBy = new Map<string, number>()
  storageFull = false
  // The account's limits (limits.ts).
  readonly local: Readonly<Local>

  readonly storage = bindModule(storage, ctx(this), [
    'refreshBadge',
    'resetRoomProfile',
    'setProfileMode',
    'setRoomProfile',
    'unlockRoomProfile',
  ])
  readonly receive = bindModule(receive, ctx(this), [
    'batch',
    'insert',
  ])
  readonly serve = bindModule(serve, ctx(this), [
    'entitled',
    'holdersOf',
    'sweepFiles',
  ])
  readonly emitter = bindModule(emitter, ctx(this), [
    'answerCoOwner',
    'coOwnerAsks',
    'editChannel',
    'setAbout',
    'setAnnouncement',
    'setAutomationsPaused',
    'setChannelFeatures',
    'setChannelIntake',
    'setColors',
    'setFeatures',
    'setFileKeep',
    'setHistory',
    'setJoinMode',
    'setJoinsPause',
    'setMemberList',
    'setName',
    'setRoleMemory',
    'setSystem',
    'setVisitors',
  ])
  readonly memory = bindModule(memory, ctx(this), [
    'memorySetter',
  ])
  readonly commandRuns = bindModule(commandRuns, ctx(this), [
    'roomCommands',
  ])
  readonly tickets = bindModule(tickets, ctx(this), [
    'roomTickets',
    'ticketDo',
  ])
  readonly hooks = bindModule(hooks, ctx(this), [
    'changeHook',
    'createHook',
    'hooksOf',
    'managesHooks',
    'signPost',
  ])
  readonly outHooks = bindModule(outHooks, ctx(this), [
    'changeOutHook',
    'createOutHook',
    'outHooksOf',
  ])
  readonly frames = bindModule(frames, ctx(this), [
    'frameLinks',
    'saveFrame',
  ])
  readonly guestMods = bindModule(guestMods, ctx(this), [
    'disconnectVoiceGuest',
    'muteVoiceGuest',
    'pauseGuest',
  ])
  readonly searchOps = bindModule(search, ctx(this), [
    'isChannel',
    'isVoiceChannel',
    'recordOf',
    'voiceAllowed',
    'voiceGuest',
    'waiting',
  ])
  readonly subscriptions = bindModule(subscriptions, ctx(this), [
    'changeFollow',
    'followChannel',
    'lists',
    'removeFollower',
  ])
  readonly categories = bindModule(categories, ctx(this), [
    'createCategory',
    'createSeparator',
    'deleteCategory',
    'deleteSeparator',
    'editCategory',
    'editSeparator',
    'moveInList',
    'placeChannel',
    'syncChannel',
    'syncWidens',
  ])
  readonly modlog = bindModule(modlog, ctx(this), [
    'moderationLog',
  ])
  readonly roles = bindModule(roles, ctx(this), [
    'assignRole',
    'createRole',
    'deleteRole',
    'editRole',
    'grandfatherRole',
    'kick',
    'leave',
    'moveRole',
    'retire',
    'revokeRole',
    'setAdmin',
    'setRoleBit',
    'slowLeft',
    'timeout',
    'unban',
  ])
  readonly moderation = bindModule(moderation, ctx(this), [
    'applyAnyway',
    'cancelMod',
    'dismissReached',
    'inviteAgain',
  ])
  readonly devices = bindModule(devices, ctx(this), [
    'disownDevice',
    'joinedRooms',
    'lostPreview',
    'myDevices',
    'newDevice',
    'reapplyAll',
    'recover',
  ])
  readonly transfer = bindModule(transfer, ctx(this), [
    'answerTransfer',
    'followTo',
    'retryCarry',
    'successors',
    'transfer',
    'transferAsks',
  ])
  readonly codes = bindModule(codes, ctx(this), [
    'acceptInvite',
    'codeText',
    'codes',
    'declineInvite',
    'invite',
    'invites',
    'joinByLink',
    'linkText',
    'redeem',
    'revokeCode',
    'revokeCodeSynced',
    'signedListing',
  ])
  readonly admission = bindModule(admission, ctx(this), [
    'answer',
    'holdMember',
    'letIn',
    'myAdmission',
    'waitingList',
  ])
  readonly runner = bindModule(runner, ctx(this), [
    'runnables',
  ])
  readonly reports = bindModule(reports, ctx(this), [
    'queued',
    'report',
    'reportsOf',
    'setReportStatus',
  ])
  readonly notices = bindModule(notices, ctx(this), [
    'dismissNotice',
    'noticesOf',
  ])
  readonly runLog = bindModule(runLog, ctx(this), [
    'runsOf',
  ])
  readonly presses = bindModule(presses, ctx(this), [
    'panelOf',
    'postPanel',
  ])
  readonly docs = bindModule(docs, ctx(this), [
    'roomDocs',
  ])
  readonly messages = bindModule(messages, ctx(this), [
    'edit',
    'loadOlder',
    'markThread',
    'markUnread',
    'pin',
    'pollAction',
    'publish',
    'react',
    'redact',
    'removeEmbed',
    'retry',
    'send',
    'setPreviewsHidden',
    'threadCounts',
    'threadOf',
    'typing',
  ])
  readonly purges = bindModule(purges, ctx(this), [
    'purge',
    'purgeCount',
  ])
  readonly views = bindModule(views, ctx(this), [
    'listThreads',
    'loadAround',
    'loadPins',
    'loadThreadAround',
    'online',
    'pulling',
    'view',
  ])

  constructor(private deps: ServerDeps) {
    this.clock = deps.clock ?? realClock
    this.followDelivery = new FollowDelivery(ctx(this))
    this.local = deps.local ?? LOCAL
    const evaluator = { acl: this.local.acl, cache: this.local.cache }
    this.host =
      deps.resolver ??
      (typeof window !== 'undefined' && typeof Worker !== 'undefined'
        ? new WorkerPool(
            () =>
              new Worker(new URL('../p2p.worker.ts', import.meta.url), {
                type: 'module',
              }) as unknown as WorkerLike,
            this.local.acl.workers,
            evaluator
          )
        : new LocalHost({ local: evaluator }))
    if (this.host instanceof WorkerPool)
      this.host.onLost = rooms => {
        for (const id of rooms) {
          const r = this.rooms.get(id)
          if (r) void this.locked(id, () => this.load(r)).catch(() => {})
        }
      }
    const { node } = deps
    this.sync = new Sync({
      claimedId: claimedId2,
      prefix: 's',
      strict: false,
      store: deps.store,
      clock: this.clock,
      me: () => node.ik,
      devices: ik => node.anyDevicesOf(ik),
      contact: ik => node.contact(ik),
      allowed: link => this.may(link.room, link.ik) !== false,
      check: (link, raw) => this.check(link.room, raw),
      checkAll: (link, raws) => receive.checkAll(ctx(this), link.room, raws),
      insert: (link, id, wire, now) => this.receive.insert(link.room, id, wire, now),
      batch: link => this.receive.batch(link.room),
      serving: {
        walk: (link, from, have, limit, bytes, state) =>
          serve.walk(ctx(this), link, from, have, limit, bytes, state),
        get: (link, ids) => serve.getFor(ctx(this), link, ids),
        push: (link, wire) => serve.pushable(ctx(this), link, wire),
      },
      stateHeads: async room => this.sumOf(room).heads,
      stateIds: room =>
        this.db.getAllKeysFromIndex(
          'events',
          'room_aseq',
          IDBKeyRange.bound([room, -Infinity], [room, Infinity])
        ),
      stateWanted: room => receive.wanted(ctx(this), room),
      checkpoints: checkpoints.serving(ctx(this)),
      onHeads: link => moderation.heard(ctx(this), link),
      onStored: (room, _from, added) => void receive.stored(ctx(this), room, added).catch(() => {}),
      onDelivered: room => {
        this.changed(room)
        for (const fn of [...this.deliveredFns]) fn()
      },
      onTyping: () => {},
      onState: room => this.changed(room),
      limits: { ...this.local.sync, ...deps.limits },
      dag: () => this.storeLimits().dag,
    })
    this.gossip = new Gossip({
      clock: this.clock,
      random: deps.random ?? Math.random,
      me: () => node.ik,
      rooms: () => this.activeRooms(),
      members: room => this.linkCandidates(room),
      may: (room, ik) => this.may(room, ik),
      budget: room => {
        if (!this.archived(room)) return null
        const g = this.gossip.limits
        return { perRoom: g.archivePerRoom, outTarget: g.archiveOutTarget }
      },
      needs: (room, ik) => {
        const next = this.archived(room) ? this.rooms.get(room)?.next : undefined
        const m = next ? membershipOf(this.sumOf(next), ik) : 'join'
        return m === null || m === 'invite'
      },
      shared: ik => this.sharedWith(ik),
      moderator: (room, ik) => can(this.sumOf(room), ik, MOD_BITS),
      sessions: ik => node.readySessions(ik),
      certs: ik => {
        const d = node.anyDevicesOf(ik)
        return d ? { ik, certs: liveCerts(d.certs, d.revocations) } : null
      },
      link: (s, room) => {
        const l = this.sync.link(s, room)
        // A peer that may hold bodies we want back.
        const rt = this.rt(room)
        if (l && (rt?.want.size || rt?.viewed.size))
          this.sync.fetch(room, [...new Set([...rt.want, ...rt.viewed])])
        return l
      },
      unlink: (s, room) => this.sync.unlink(s, room),
      links: room => this.sync.linksOf(room),
      linksOn: s => this.sync.linksOn(s),
      refused: (s, room) => receive.tellRemoved(ctx(this), s, room),
      dialing: ik => node.isDialing(ik),
      dialable: ik => node.canDial(ik),
      idle: s => this.idle(s),
      onTick: () => this.tick(),
      channel: (room, ch) => this.searchOps.isChannel(room, ch),
      typingAllowed: (room, ch) => messages.switchesIn(ctx(this), room, ch).part('typing') !== null,
      sees: (room, ch, ik) => (channelPermsOf(this.sumOf(room), ik, ch) & P.ViewChannel) !== 0,
      settled: (room, ik) =>
        this.myMembership(room) === 'join' && membershipOf(this.sumOf(room), ik) === 'join',
      onPresence: room => this.changed(room),
      signer: () => {
        const a = node.author()
        return a ? { dk: keyId(a.dk.pk), sk: a.dk.sk } : null
      },
      device: (room, ik, dk) => memberOf(this.sumOf(room), ik)?.devs.includes(dk) === true,
      hides: room => !this.presence(room).shown,
      canHide: room => this.canHide(room),
      onTyping: room => this.typingChanged(room),
      limits: { ...this.local.gossip, ...deps.gossip },
    })
    this.voice = new Voice({
      clock: this.clock,
      me: () => node.ik,
      sessions: room => node.allReady().filter(s => search.voiceMember(ctx(this), room, s.remote?.ik)),
      links: room =>
        this.sync
          .linksOf(room)
          .filter(l => search.voiceMember(ctx(this), room, l.ik))
          .map(l => l.session),
      sessionsOf: ik => node.readySessions(ik),
      member: (room, ik) => search.voiceMember(ctx(this), room, ik),
      isVoice: (room, ch) => this.searchOps.isVoiceChannel(room, ch),
      device: (room, ik, dk) => memberOf(this.sumOf(room), ik)?.devs.includes(dk) === true,
      signer: () => {
        const a = node.author()
        return a ? { dk: keyId(a.dk.pk), sk: a.dk.sk } : null
      },
      audio: () => deps.audio?.() ?? { muted: false, deafened: false },
      allowed: (room, ch, ik) => this.searchOps.voiceAllowed(room, ch, ik),
      userLimit: (room, ch) => search.voiceUserLimit(ctx(this), room, ch),
      bypassLimit: (room, ch, ik) => search.voiceBypassLimit(ctx(this), room, ch, ik),
      onFull: deps.voiceFull,
      mediaChoices: (room, ch) => callMediaChoices(messages.switchesIn(ctx(this), room, ch)),
      rights: (room, ch, ik) => search.voiceRights(ctx(this), room, ch, ik),
      guest: (room, ch, via, g) => search.voiceGuest(ctx(this), room, ch, via, g),
      certs: ik => {
        const d = node.anyDevicesOf(ik)
        return d ? { ik, certs: liveCerts(d.certs, d.revocations) } : null
      },
      onChange: room => this.changed(room),
      wake: () => node.schedule(),
      sfu: deps.sfuHost,
      limits: { ...this.local.voice, ...deps.voice },
    })
    node.use({
      attach: s => {
        this.sync.attach(s)
        this.gossip.attach(s)
        this.voice.attach(s)
        s.on('gredeem', m => codes.onRedeem(ctx(this), m, s))
        s.on('gredeemed', m => codes.onRedeemed(ctx(this), m, s))
        s.on('gjoin', m => codes.onJoin(ctx(this), m, s))
        s.on('gjoined', m => codes.onRedeemed(ctx(this), m, s))
        s.on('ginvite', m => codes.onInvite(ctx(this), m, s))
        s.on('gmember', m => receive.onMember(ctx(this), m, s))
        s.on('gbundle', m => emitter.onBundle(ctx(this), m, s))
        s.on('gbundled', m => codes.onRedeemed(ctx(this), m, s))
        s.on('gxfer', m => transfer.onTransfer(ctx(this), m, s, 'take'))
        s.on('gxfered', m => codes.onRedeemed(ctx(this), m, s))
        s.on('gcosign', m => transfer.onTransfer(ctx(this), m, s, 'cosign'))
        s.on('gcosigned', m => codes.onRedeemed(ctx(this), m, s))
        s.on('greport', m => void reports.onReport(ctx(this), m, s))
        s.on('greported', m => codes.onRedeemed(ctx(this), m, s))
        s.on('wbkey', m => frames.onFrameKeys(ctx(this), m, s))
        s.on('wbkeyed', m => codes.onRedeemed(ctx(this), m, s))
        s.on('onb_answer', m => void admission.onAnswer(ctx(this), m, s))
        s.on('onb_answered', m => codes.onRedeemed(ctx(this), m, s))
      },
      rooms: () => this.activeRooms().length,
      ready: s => {
        this.gossip.ready(s)
        this.voice.ready(s)
        codes.offerInvites(ctx(this), s)
        receive.farewell(ctx(this), s)
        void reports.retryReports(ctx(this), s).catch(() => {})
        void admission.retryAnswers(ctx(this), s).catch(() => {})
      },
      targets: () => this.gossip.targets(),
      urgent: () => this.voice.targets(),
      keep: s => this.voice.keeps(s.remote?.ik, s.remote?.dk),
      wanted: (ik, hello) => this.wantedPeer(ik, hello),
      member: ik => this.coMember(ik),
      learn: (ik, certs, revs, profile) => void this.learn(ik, certs, revs, profile),
      devices: ik => {
        const r = this.idents.get(ik)
        return r ? { certs: r.certs, revocations: r.revocations } : null
      },
      owner: dk => {
        for (const r of this.idents.values()) if (r.certs.some(c => c.dk === dk)) return r.ik
        return null
      },
    })
    deps.dms.moreEntitled = (ik, h) => this.serve.entitled(ik, h)
    deps.dms.moreHolders = h => this.serve.holdersOf(h)
    deps.dms.moreExpired = (ik, h) => serve.expiredFor(ctx(this), ik, h)
  }

  get me() {
    return this.deps.node.ik
  }

  get db(): P2pDatabase {
    return this.deps.store.db
  }

  // ----- Lifecycle -----

  async start() {
    const generation = ++this.generation
    this.stopped = false
    const idents = await this.db.getAll('idents')
    if (generation !== this.generation) return
    for (const r of idents) this.idents.set(r.ik, r)
    const rooms = await this.deps.store.rooms()
    if (generation !== this.generation) return
    for (const r of rooms) {
      if (r.kind !== 'server') continue
      this.rooms.set(r.id, r)
      await this.load(r)
      await resumeSeal(ctx(this), r.id)
      if (generation !== this.generation) return
    }
    // Rooms that filled under lower limits than these take events again; one whose rules this
    // build doesn't run (or doesn't know yet) only within what it stores of it.
    const unknown = (r: RoomRecord) => !knownRules(this.sumOf(r.id).rules)
    const refitted = await refitFull(this.db, 'server', this.storeLimits().dag, unknown)
    if (generation !== this.generation) return
    for (const id of refitted) {
      const r = this.rooms.get(id)
      if (r) this.rooms.set(id, { ...r, full: false })
    }
    this.started = true
    this.gossip.start()
    this.voice.start()
    this.followDelivery.start()
    for (const id of this.rooms.keys()) void storage.refreshMe(ctx(this), id).catch(() => {})
    this.indexing = this.indexPass(generation)
    // A new copy loaded before its old one is checked and carried again now.
    for (const r of this.rooms.values()) {
      if (r.prev) void this.checkMigrated(r.id, r.prev).catch(() => {})
      if (r.carry && r.carry.state !== 'done' && r.carry.state !== 'failed')
        void transfer.carryOver(ctx(this), r.id).catch(() => {})
    }
  }

  // Every stored room is loaded.
  private started = false

  // Search index: built again from the stored events step by step until it is complete (the
  // first start on this schema, after an import).
  indexed = false
  indexing: Promise<void> = Promise.resolve()
  private generation = 0
  private stopped = false

  private async indexPass(generation: number) {
    try {
      while (generation === this.generation && !this.deps.store.closed) {
        const skip = (room: string) => this.readOnly(room) !== null
        if (await rebuildStep(this.db, this.local.search, skip)) {
          if (generation === this.generation) this.indexed = true
          return
        }
        await sleep(time(), 0)
      }
    } catch {
      // Storage went away.
    }
  }

  stop() {
    ++this.generation
    this.started = false
    this.stopped = true
    for (const t of this.lockTimers.values()) this.clock.clear(t)
    this.lockTimers.clear()
    for (const rt of this.rts.values()) {
      stopTimers(ctx(this), rt)
      stopSeals(ctx(this), rt)
    }
    this.voice.leave()
    this.followDelivery.stop()
    this.voice.stop()
    this.gossip.stop()
    this.sync.stop()
    if (this.host instanceof WorkerPool) this.host.stop()
  }

  // Every gossip tick: joins that wait, held events that are due, invites redeemed and never
  // used, timed changes of automations that are due their undo, the schedule slots of
  // automations that are owed, the role presses that stood long enough, and bans that stood
  // long enough for what the banned member wrote to be purged.
  private tick() {
    const now = this.clock.now()
    if (now - this.filesSweptAt >= SWEEP_MS) {
      this.filesSweptAt = now
      void this.serve.sweepFiles().catch(() => {})
    }
    for (const r of this.rooms.values()) {
      if (r.joining) loader.maybeJoin(ctx(this), r.id)
      for (const ik of r.joining?.from ?? []) this.prefer(r.id, ik)
      const rt = this.rt(r.id)
      if (rt?.held.size) {
        const due = [...rt.held].filter(([, h]) => h.due <= now)
        for (const [id, h] of due) {
          rt.held.delete(id)
          void this.receive.insert(r.id, id, h.wire, h.receivedAt).catch(() => {})
        }
      }
      void this.lapseRedeems(r.id).catch(() => {})
      if (rt?.vouch.size) receive.vouch(ctx(this), r.id, rt, now)
      if (rt?.mods.length) void moderation.runMods(ctx(this), r.id)
      if (!r.legacy) void undoDue(ctx(this), r.id).catch(() => {})
      if (!r.legacy) void runSlots(ctx(this), r.id).catch(() => {})
      if (!r.legacy) void presses.pressesDue(ctx(this), r.id).catch(() => {})
      if (!rt || r.legacy) continue
      storage.tick(ctx(this), r, rt, now)
      checkpoints.tick(ctx(this), r.id)
    }
  }

  onChange(fn: (room: string) => void) {
    this.changeFns.add(fn)
    return () => void this.changeFns.delete(fn)
  }

  onArrive(fn: (a: ServerArrival) => void) {
    this.arriveFns.add(fn)
    return () => void this.arriveFns.delete(fn)
  }

  // Edits and redactions stored here, by the events they are aimed at.
  onAimed(fn: (targets: string[]) => void) {
    this.aimedFns.add(fn)
    return () => void this.aimedFns.delete(fn)
  }

  private aimed(recs: EventRecord[]) {
    const targets = aimedAt(recs)
    if (targets.length) for (const fn of this.aimedFns) fn(targets)
  }

  onTyping(fn: (room: string) => void) {
    this.typingFns.add(fn)
    return () => void this.typingFns.delete(fn)
  }

  private changed(room: string) {
    this.followDelivery.change()
    this.watchLocks(room)
    for (const fn of this.changeFns) fn(room)
  }

  private lockTimers = new Map<string, unknown>()

  // A profile lock that runs out changes what the server shows without any event: its views are
  // built again then.
  private watchLocks(room: string) {
    const had = this.lockTimers.get(room)
    if (had !== undefined) this.clock.clear(had)
    this.lockTimers.delete(room)
    if (this.stopped || !this.rooms.has(room)) return
    const now = this.clock.now()
    const next = nextLockEnd(
      membersOf(this.sumOf(room)).map(m => m.reset),
      Math.floor(now / 1000)
    )
    if (next === null) return
    this.lockTimers.set(
      room,
      this.clock.set(
        () => {
          this.lockTimers.delete(room)
          this.changed(room)
        },
        Math.min(next * 1000 - now + 1000, 2 ** 31 - 1)
      )
    )
  }

  // Whether the room lets its members appear offline.
  canHide(room: string) {
    return registeredSwitches(this.sumOf(room).features).part('appear_offline') !== null
  }

  // How the room shows us while we are connected.
  presence(room: string) {
    return placePresence(
      this.canHide(room),
      this.deps.statusChoice?.(room) ?? 'default',
      this.deps.appearsOffline?.() ?? false
    )
  }

  // Our choice for `room`, the account's setting or a room's rule changed: members we have a
  // session with hear where we appear offline now.
  statusChanged(room?: string) {
    this.gossip.tellHiding()
    for (const r of room === undefined ? this.activeRooms() : [room]) this.changed(r)
  }

  private typingChanged(room: string) {
    for (const fn of this.typingFns) fn(room)
  }

  private rt(room: string): Rt | null {
    return this.rts.get(room) ?? null
  }

  private ensureRt(room: string): Rt {
    let rt: RtParts | undefined = this.rts.get(room)
    if (!rt) {
      rt = {
        sum: emptySummary(),
        sumDirty: 'all',
        lock: Promise.resolve(),
        loading: null,
        joinPosted: false,
        others: null,
        pending: new Map(),
        pendingBytes: 0,
        waits: new Map(),
        held: new Map(),
        rejected: new Set(),
        vouch: new Map(),
        vouchedAt: -Infinity,
        need: new Set(),
        storeDirty: true,
        storeAt: -Infinity,
        bodiless: new Set(),
        want: new Set(),
        wantAt: -Infinity,
        viewed: new Set(),
        evictFrom: new Map(),
        proofs: new Map(),
        proofed: new Map(),
        proofTimes: new RateWindow(60 * 60_000, () => this.local.server.proofsPerHour),
        ackDue: null,
        ackAt: -Infinity,
        views: new Map(),
        mods: [],
        modsBusy: false,
        reports: new Map(),
        reached: [],
        reapply: [],
        joinWait: null,
        // Kept in the room record until this device is set up anew (its key changes).
        conflict: !!storage.myDev(ctx(this)) && this.rooms.get(room)?.conflict === storage.myDev(ctx(this)),
        following: false,
        carrying: false,
        migrateDiff: null,
        carryAckAt: -Infinity,
        carryAckCount: null,
        carryDone: false,
        carryAcks: 0,
        carrySeen: null,
        carryAt: 0,
      }
      this.rts.set(room, rt)
    }
    return rt
  }

  // Runs `fn` after everything else that changes this room.
  private locked<T>(room: string, fn: () => Promise<T>): Promise<T> {
    const rt = this.ensureRt(room)
    const run = rt.lock.then(fn, fn)
    syncPart(rt).lock = run.catch(() => {})
    return run
  }

  // Signing is serialized per device key across tabs: a Web Lock where there is one.
  private withDevice<T>(dk: string, fn: () => Promise<T>): Promise<T> {
    const locks = webLocks()
    if (locks) return locks.request(`rchat-p2p-dev:${dk}`, fn) as Promise<T>
    const prev = this.devLocks.get(dk) ?? Promise.resolve()
    const run = prev.then(fn, fn)
    this.devLocks.set(
      dk,
      run.catch(() => {})
    )
    return run
  }

  sumOf(room: string): Summary {
    return this.rt(room)?.sum ?? emptySummary()
  }

  // ----- Rooms and members -----

  isServer(room: string) {
    return this.rooms.has(room)
  }

  serverRooms() {
    return [...this.rooms.values()]
  }

  // Writes a server room record; never over a DM's (a forged room id can't take a DM over).
  private async putRoom(rec: RoomRecord) {
    const tx = this.db.transaction('rooms', 'readwrite')
    const cur = await tx.store.get(rec.id)
    if (cur && cur.kind !== 'server') {
      await tx.done
      throw new ServerError(BAD_CODE)
    }
    await tx.store.put(rec)
    await tx.done
    this.rooms.set(rec.id, rec)
  }

  // Whether a room id is (or would be) a DM's: a stored record that isn't a server, or the DM
  // room of us and any contact. Invites and codes naming one are refused.
  private async isDmId(id: string) {
    const cur = await this.deps.store.room(id)
    if (cur && cur.kind !== 'server') return true
    return (await this.deps.store.contacts()).some(c => dmRoomId(this.me, c.ik) === id)
  }

  // Deletes a server room record that holds nothing (never a DM's).
  private async dropEmpty(room: string) {
    const tx = this.db.transaction('rooms', 'readwrite')
    const r = await tx.store.get(room)
    const gone = !!r && r.kind === 'server' && r.count === 0
    if (gone) await tx.store.delete(room)
    await tx.done
    if (r?.kind === 'server') {
      this.rooms.delete(room)
      this.rts.delete(room)
      this.host.drop(room)
    }
    return gone
  }

  private async updateRoom(
    id: string,
    fn: (cur: RoomRecord) => RoomRecord | null,
    pings: PingRec[] = []
  ) {
    const next = await countWithPings(
      this.deps.store,
      id,
      fn,
      pings,
      this.clock.now(),
      this.local.inbox
    )
    if (next) this.rooms.set(id, next)
    return next
  }

  myMembership(room: string) {
    return membershipOf(this.sumOf(room), this.me)
  }

  // Read-only: made under rules this build doesn't run.
  readOnly(room: string): string | null {
    const r = this.rooms.get(room)
    if (r?.legacy) return LEGACY_TEXT
    const rules = this.sumOf(room).rules
    return rules !== null && !knownRules(rules) ? UPDATE_TEXT : null
  }

  // Nothing more can be signed here: read-only, or transferred to a new copy (only a leave).
  private frozen(room: string) {
    return !!this.readOnly(room) || this.sumOf(room).upgraded
  }

  // Rooms we sync: joined, invited, or on our way in.
  private activeRooms() {
    const out: string[] = []
    for (const r of this.rooms.values()) {
      if (r.legacy) continue
      const m = this.myMembership(r.id)
      if (m === 'join' || m === 'invite' || r.joining || this.outForNow(r)) out.push(r.id)
    }
    return out
  }

  // Worked out once per state (gossip asks on every frame).
  private joinedOthers(room: string) {
    const rt = this.rt(room)
    if (!rt) return []
    if (rt.others?.sum === rt.sum) return rt.others.list
    const list = membersOf(rt.sum)
      .filter(m => m.m === 'join' && m.ik !== this.me)
      .map(m => m.ik)
    // Following a transfer, on our way in: the old copy's members, who may hold the
    // new one already.
    const r = this.rooms.get(room)
    if (r?.prev && r.joining && membershipOf(rt.sum, this.me) !== 'join')
      for (const m of membersOf(this.sumOf(r.prev)))
        if (m.m === 'join' && m.ik !== this.me && !list.includes(m.ik)) list.push(m.ik)
    viewPart(rt).others = { sum: rt.sum, list }
    return list
  }

  /** Current members who may receive a wake for this room. A channel check filters restricted messages. */
  wakePeers(room: string, channel?: string, advertised?: ReadonlySet<string>): string[] {
    const summary = this.sumOf(room)
    if (summary.upgraded || this.myMembership(room) !== 'join') return []
    return this.joinedOthers(room).filter(ik => {
      if (advertised && !advertised.has(ik)) return false
      const contact = this.deps.node.contact(ik)
      return (
        !contact?.ignored &&
        contact?.state !== 'blocked' &&
        (channel === undefined || (channelPermsOf(summary, ik, channel) & P.ViewChannel) !== 0)
      )
    })
  }

  // A joined member of the old copy of a new copy we follow.
  private oldMember(r: RoomRecord, ik: string) {
    return !!r.prev && membershipOf(this.sumOf(r.prev), ik) === 'join'
  }

  // A new copy we joined lately: we may still know few of its members.
  private settling(r: RoomRecord | undefined) {
    if (!r?.prev) return false
    const me = memberOf(this.sumOf(r.id), this.me)
    return me?.m === 'join' && this.clock.now() - (me.joinTs ?? 0) < this.local.server.settleMs
  }

  // Who a room links with: its joined members; a new copy we joined lately, the old copy's
  // members too that we don't know to be in or out here, who may hold it and tell us who is in.
  private linkCandidates(room: string) {
    const list = this.joinedOthers(room)
    const r = this.rooms.get(room)
    const rt = this.rt(room)
    if (!rt || !r?.prev || !this.settling(r)) return list
    const old = this.sumOf(r.prev)
    if (rt.candidates?.sum === rt.sum && rt.candidates.old === old) return rt.candidates.list
    const have = new Set(list)
    const extra = membersOf(old)
      .filter(m => m.m === 'join' && m.ik !== this.me && !have.has(m.ik))
      .filter(m => this.carriedHere(r, m.ik))
      .filter(m => {
        const here = membershipOf(rt.sum, m.ik)
        return here === null || here === 'invite'
      })
      .map(m => m.ik)
    const out = extra.length ? [...list, ...extra] : list
    viewPart(rt).candidates = { sum: rt.sum, old, list: out }
    return out
  }

  // Whether the new copy `r` brings `ik` over: its carry-over names them, or before
  // that is here, the old copy's members at the upgrade do. False while neither is known.
  private carriedHere(r: RoomRecord, ik: string) {
    if (!r.prev || !this.oldMember(r, ik)) return false
    const named = this.rt(r.id)?.carriedMembers
    if (named) return named.has(ik)
    const at = this.rt(r.prev)?.carried
    if (!at) return false
    at.set ??= new Set(at.s.members)
    return at.set.has(ik)
  }

  // An old copy whose new copy we are in: it keeps a link or two, so members who were
  // away hear of the transfer, and takes no more of the session budget.
  private archived(room: string) {
    const next = this.rooms.get(room)?.next
    return !!next && this.sumOf(room).upgraded && this.myMembership(next) === 'join'
  }

  private sharedWith(ik: string) {
    let n = 0
    for (const id of this.rooms.keys()) if (membershipOf(this.sumOf(id), ik) === 'join') n += 1
    return n
  }

  // A member (or invitee) of a server we are in; nothing for one we have left or lost.
  private coMember(ik: string) {
    for (const room of this.rooms.keys()) {
      const s = this.sumOf(room)
      const mine = membershipOf(s, this.me)
      if (mine !== 'join' && mine !== 'invite') {
        if (this.may(room, ik) === 'full') return true
        continue
      }
      const m = membershipOf(s, ik)
      if (m === 'join' || m === 'invite') return true
    }
    return false
  }

  // Whether we link `room` with `ik`, and what we may serve them there.
  may(room: string, ik: string): LinkKind {
    const r = this.rooms.get(room)
    if (!r || r.legacy) return false
    const s = this.sumOf(room)
    const mine = membershipOf(s, this.me)
    // On our way in we have no state yet: whoever let us in is who we sync with (or, following a
    // transfer, any member of the old copy: the new owner links with a few at a time).
    if (r.joining && mine !== 'join' && (this.isPreferred(room, ik) || this.oldMember(r, ik)))
      return 'full'
    const m = membershipOf(s, ik)
    // Out by a cascade or by someone else's removal, lately: the ACL only, with members, so we
    // learn of an invite back, or of the removal being undone.
    if ((mine === 'leave' || mine === 'ban') && !r.joining && this.outForNow(r))
      return m === 'join' ? 'state' : false
    if (mine !== 'join' && mine !== 'invite' && !r.joining) return false
    if (m === 'join') return 'full'
    if (m === 'invite') return 'state'
    // A member of the old copy this one doesn't know yet: the state, so who is in
    // spreads from those who hold it; only one the carry-over names (before it is here, the
    // upgrade's member list).
    if (m === null && (mine === 'join' || mine === 'invite') && this.carriedHere(r, ik))
      return 'state'
    // Cut out by a cascade: they get the ACL, so they learn it (and of an invite back).
    if (mine === 'join' && cutOut(s, ik, this.clock.now(), this.local.misc)) return 'state'
    return mine === 'join' && this.redeeming(room, ik) ? 'state' : false
  }

  // Out of a room by a cascade (no removal of ours) within the last week.
  private lostByCascade(r: RoomRecord) {
    return !!r.cascade && this.clock.now() - r.cascade < this.local.misc.cutMs
  }

  // Out by a cascade, or by someone else's removal, within the last week.
  private outForNow(r: RoomRecord) {
    if (this.lostByCascade(r)) return true
    const m = memberOf(this.sumOf(r.id), this.me)
    return (
      !!m?.rem &&
      m.by !== this.me &&
      this.clock.now() - (m.remTs ?? -Infinity) < this.local.misc.cutMs
    )
  }

  private isPreferred(room: string, ik: string) {
    return this.gossip.isPreferred(room, ik)
  }

  private prefer(room: string, ik: string) {
    this.gossip.prefer(room, ik)
  }

  // People who redeemed a code with us and may sync the ACL to join, per room.
  private redeemers = new Map<string, Map<string, Redeemer>>()

  private redeemersOf(room: string) {
    const map = this.redeemers.get(room)
    if (!map) return new Map<string, Redeemer>()
    const s = this.sumOf(room)
    for (const [ik, r] of map) {
      const m = membershipOf(s, ik)
      if (m === 'join') {
        // A real joiner: the code's limits are for invites nobody uses.
        const u = this.codeUseOf(room, r.code)
        u.lapses = 0
        const i = r.at === undefined ? -1 : u.adds.indexOf(r.at)
        if (i >= 0) u.adds.splice(i, 1)
      }
      if (m === 'join' || m === 'ban') map.delete(ik)
    }
    return map
  }

  // What each code made us post here: invites not used yet, by our clock, and lapses in
  // a row.
  private codeUse = new Map<string, { adds: number[]; lapses: number; until: number }>()

  private codeUseOf(room: string, code: string) {
    const key = `${room}\n${code}`
    let u = this.codeUse.get(key)
    if (!u) this.codeUse.set(key, (u = { adds: [], lapses: 0, until: 0 }))
    return u
  }

  // Whether we take a code now: not paused here, and under its hourly invites.
  private codeOpen(room: string, code: string, now: number) {
    const u = this.codeUseOf(room, code)
    const per = this.local.server.codeAddsPerHour
    const adds = new RateWindow(60 * 60_000, per, u.adds).count(now)
    return u.until <= now && adds < per
  }

  // Codes we stopped taking here, by hash.
  pausedCodes(room: string) {
    const now = this.clock.now()
    const out = new Set<string>()
    for (const [id, c] of Object.entries(this.sumOf(room).codes))
      if ((this.codeUse.get(`${room}\n${id}`)?.until ?? 0) > now) out.add(c.h)
    return out
  }

  private redeeming(room: string, ik: string) {
    const r = this.redeemersOf(room).get(ik)
    return !!r && r.until > this.clock.now()
  }

  // Housekeeping: an invite posted for a redeemer who didn't join within the redeem
  // time is withdrawn.
  private async lapseRedeems(room: string) {
    const map = this.redeemersOf(room)
    const now = this.clock.now()
    for (const [ik, r] of map) {
      if (r.until > now) continue
      map.delete(ik)
      const m = memberOf(this.sumOf(room), ik)
      if (m?.m !== 'invite' || !m.adds?.includes(r.add)) continue
      const u = this.codeUseOf(room, r.code)
      if ((u.lapses += 1) >= this.local.server.codeLapses) {
        u.until = now + this.local.server.codePauseMs
        u.lapses = 0
        this.changed(room)
      }
      await this.emit(room, 'uninvite', () => ({ to: ik })).catch(() => {})
    }
  }

  // A session with someone who isn't a contact, left without room links: closed shortly after,
  // unless it found a use again.
  private idle(s: Session) {
    const ik = s.remote?.ik
    if (!ik || this.deps.node.contact(ik)) return
    this.clock.set(() => {
      if (s.state !== 'ready' || this.sync.linksOn(s).length || this.deps.node.contact(ik)) return
      if (this.voice.keeps(ik, s.remote?.dk)) return
      if ([...this.rooms.keys()].some(room => this.redeeming(room, ik))) return
      if (this.clock.now() - s.lastUseful < this.local.server.idleMs) return this.idle(s)
      s.close('closed')
    }, this.local.server.idleMs)
  }

  // A hello from someone who isn't a mutual contact: kept when they are a member (or invited)
  // of one of our rooms, or come to redeem an invite code of a room we are in.
  private wantedPeer(ik: string, hello: Message) {
    for (const room of this.rooms.keys())
      if (this.may(room, ik) || receive.removed(ctx(this), room, ik)) return true
    const rci = hello.rci
    return (
      typeof rci === 'string' &&
      this.myMembership(rci) === 'join' &&
      can(this.sumOf(rci), this.me, P.Invite)
    )
  }

  private async learn(
    ik: string,
    certs: Cert[],
    revs: Cert[] | unknown[],
    profile: Profile | null
  ) {
    const cur = this.idents.get(ik)
    const lim = this.local.contacts
    const revocations = mergeRevocations(cur?.revocations ?? [], revs as never[], ik, lim)
    const merged = mergeCerts(cur?.certs ?? [], certs, ik, revocations, lim)
    const newer =
      profile && verifyProfile(profile, ik) && profile.updated > (cur?.profile?.updated ?? -1)
    if (
      cur &&
      !newer &&
      merged.length === cur.certs.length &&
      revocations.length === cur.revocations.length
    )
      return
    const next: IdentRecord = {
      ik,
      certs: merged,
      revocations,
      profile: newer ? profile : (cur?.profile ?? null),
      updated: this.clock.now(),
    }
    this.idents.set(ik, next)
    await this.db.put('idents', next).catch(() => {})
  }

  // What we know a member calls themselves (our petname for contacts first).
  nameOf(ik: string, room?: string) {
    if (ik === this.me) return this.deps.node.name
    const titled = this.deps.titled?.(ik)
    if (titled) return titled
    const c = this.deps.node.contact(ik)
    if (c && (c.petname || c.name)) return displayName(c)
    if (room) {
      const nick = this.roomProfileOf(room, ik).look?.name
      if (nick) return nick
      const n = memberOf(this.sumOf(room), ik)?.profile?.name
      if (typeof n === 'string' && n.trim()) return clip(n, this.local.server.memberNameMax)
    }
    const p = this.idents.get(ik)?.profile
    if (p) return p.name
    return 'Member'
  }

  // The name someone gives themselves (their profile), never our petname for them: what a
  // forward carries to others.
  profileName(ik: string, room?: string) {
    if (ik === this.me) return this.deps.node.name
    const n = room ? memberOf(this.sumOf(room), ik)?.profile?.name : undefined
    if (typeof n === 'string' && n.trim()) return clip(n, this.local.server.memberNameMax)
    const c = this.deps.node.contact(ik)
    if (c?.name) return c.name
    return this.idents.get(ik)?.profile?.name || 'Member'
  }

  // ----- Loading -----

  private load(r: RoomRecord, records = true): Promise<void> {
    return loader.load(ctx(this), r, records)
  }

  private purge(room: string, ids: string[], mode?: storage.StoragePurge) {
    return storage.purge(ctx(this), room, ids, mode)
  }

  private evictForSpace(room: string, size: number, total: boolean, restore = false) {
    return storage.evictForSpace(ctx(this), room, size, total, restore)
  }

  // Writes our profile again wherever what it says of our identity changed.
  refreshProfiles() {
    for (const id of this.rooms.keys()) void storage.refreshMe(ctx(this), id).catch(() => {})
  }

  // How a member asks to be answered, as their profile in the server says.
  replyPreferenceOf(room: string, ik: string): ReplyPreference | null {
    if (ik === this.me) return this.deps.node.replyPreference
    return identityReplies(memberOf(this.sumOf(room), ik)?.profile)
  }

  // A member's room profile as the room shows it now, under its mode and the resets that count.
  roomProfileOf(room: string, ik: string): PlaceProfile {
    const s = this.sumOf(room)
    return shownRoomProfile(memberOf(s, ik), s.profiles, this.clock.now(), cleanName)
  }

  // What this device set for us in a server.
  myRoomProfile(room: string): RoomExtras {
    return this.rooms.get(room)?.profile ?? {}
  }

  // Whether a moderator's lock on a member's room profile runs now.
  roomLockOf(room: string, ik: string): LockState {
    return roomLock(memberOf(this.sumOf(room), ik)?.reset, Math.floor(this.clock.now() / 1000))
  }

  // ----- Receiving -----

  check(room: string, raw: unknown): Promise<Check> {
    return receive.check(ctx(this), room, raw)
  }

  private take(
    room: string,
    id: string,
    w: CheckedWire2,
    now: number,
    peer = false,
    b?: Arrivals
  ): Promise<Inserted> {
    return receive.take(ctx(this), room, id, w, now, peer, b)
  }

  // What the servers' events are stored within now: the account's limits, with the budgets set
  // apart (deps) first.
  storeLimits(): StoreLimits {
    const l = this.local
    return { dag: capped(l.dag, this.deps), share: l.share, search: l.search }
  }

  private saving = new Set<string>()

  // A removal sent to us directly (it bypasses sync's pace): one per room per session, and only
  // while we are still in.
  private memberFrames = new WeakMap<Session, Set<string>>()

  // ----- Our own events -----

  private author() {
    return emitter.author(ctx(this))
  }

  private emit(
    room: string,
    t: string,
    make: (plan: Plan, signedMs: number) => Record<string, unknown>,
    opts: EmitOpts = {}
  ) {
    return emitter.emit(ctx(this), room, t, make, opts)
  }

  private emitNow(
    room: string,
    t: string,
    make: (plan: Plan, signedMs: number) => Record<string, unknown>,
    opts: EmitOpts = {}
  ): Promise<string> {
    return emitter.emitNow(ctx(this), room, t, make, opts)
  }

  create(name: string, coOwners: string[] = []): Promise<string> {
    return emitter.create(ctx(this), name, coOwners)
  }

  // Runs command `name` in channel `ch` as this device's member.
  runCommand(room: string, ch: string, name: string, args: Record<string, string>) {
    const cx = ctx(this)
    return commandRuns.runCommand(cx, room, ch, name, args, (body, event) =>
      tryDoc(cx, room, body, event)
    )
  }

  addChannel(
    room: string,
    name: string,
    opts: { restrictView?: boolean; kind?: 'text' | 'voice' } = {}
  ) {
    return emitter.addChannel(ctx(this), room, name, opts)
  }

  setOverwrite(
    room: string,
    ch: string,
    subj: string,
    allow: number,
    deny: number,
    reason?: string
  ) {
    return categories.setChannelOverwrite(ctx(this), room, ch, subj, { allow, deny }, reason)
  }

  // ----- Categories -----

  addChannelIn(
    room: string,
    name: string,
    cat: string,
    opts: { restrictView?: boolean; kind?: 'text' | 'voice' } = {}
  ) {
    return categories.addChannelIn(ctx(this), room, name, cat, opts)
  }

  setCategoryOverwrite(
    room: string,
    cat: string,
    subj: string,
    allow: number,
    deny: number,
    reason?: string
  ) {
    return categories.setCategoryOverwrite(ctx(this), room, cat, subj, { allow, deny }, reason)
  }

  // "Encrypt stored messages" of a room: every member's device stores the events it gets from
  // then on sealed, or plain again.
  setStore(room: string, on: boolean, earlier = false) {
    return sealing.setStore(ctx(this), room, on, earlier)
  }

  ban(
    room: string,
    ik: string,
    reason?: string,
    wipe = false,
    terms: { seconds?: number; purgeH?: number } = {}
  ) {
    return roles.ban(ctx(this), room, ik, reason, wipe, terms)
  }

  // Whether we may make `ik` an admin with the canonical mask `mask`, or change theirs to it.
  mayGiveAdmin(room: string, ik: string, mask: bigint) {
    return mayGiveAdmin(this.sumOf(room), this.me, ik, mask)
  }

  // Waits until each of our `events` reached a member of its server (one acknowledged it), for at
  // most `ms`. True when every one did. A store that can't be read leaves it to the bound.
  delivered(events: readonly Outgoing[], ms: number): Promise<boolean> {
    return new Promise(resolve => {
      let done = false
      const finish = (ok: boolean) => {
        if (done) return
        done = true
        this.deliveredFns.delete(check)
        this.clock.clear(timer)
        resolve(ok)
      }
      const check = () =>
        void Promise.all(events.map(e => this.db.get('outbox', e.id))).then(
          rows => rows.every(o => o !== undefined && o.deliveredTo.length > 0) && finish(true),
          () => {}
        )
      const timer = this.clock.set(() => finish(false), ms)
      this.deliveredFns.add(check)
      check()
    })
  }

  forget(room: string) {
    return roles.forget(ctx(this), room)
  }

  // ----- Moderation waits for sync -----

  private modSeq = 0

  moderate<T>(
    room: string,
    what: { act: string; who?: string },
    run: () => Promise<T>
  ): Promise<T | null> {
    return moderation.moderate<T>(ctx(this), room, what, run)
  }

  // ----- Transfer -----

  // Questions about a transfer from an owner: take ownership of a new copy, or (a co-owner)
  // approve it. Answered from the UI, or nothing in time.
  private xferAsks = new Map<
    string,
    {
      kind: 'take' | 'cosign'
      from: string
      room: string
      name: string
      to: string
      g?: WireV2
      // The rules of the server a countersignature is asked for, from its genesis.
      rules?: unknown
      s: Session
    }
  >()

  private checkMigrated(room: string, prev: string, tries = 0) {
    return transfer.checkMigrated(ctx(this), room, prev, tries)
  }

  // ----- Invite codes -----

  issueCode(room: string, ttl: number, label = '', opts: { ch?: string; max?: number } = {}) {
    return codes.issueCode(ctx(this), room, ttl, label, opts)
  }

  // Codes whose revocation waits for sync: refused here from the moment it is asked.
  private holding = new Set<string>()

  // ----- Reports -----

  private reportsRevs = 0

  // Counts up whenever the reports this device keeps or sends change.
  get reportsRev() {
    return this.reportsRevs
  }

  private reportsChanged(room: string) {
    this.reportsRevs += 1
    this.changed(room)
  }

  private request(
    s: Session,
    msg: Message,
    ms = this.local.server.redeemMs
  ): Promise<Message | null> {
    return codes.request(ctx(this), s, msg, ms)
  }

  // What doc `body` would do on `event` in `room`, with nothing done (`triggers.tryDoc`).
  tryDoc(room: string, body: unknown, event: AutoEvent) {
    return tryDoc(ctx(this), room, body, event)
  }

  // Presses component `cid` of the runner post `target` (`press_runs.press`).
  press(room: string, target: string, cid: string, values: string[] = []) {
    return presses.press(ctx(this), room, target, cid, values)
  }

  // Signs and posts an automation or onboarding doc in channel `ch`.
  postDoc(room: string, kind: docs.DocKind, ch: string, content: Record<string, unknown>) {
    return this.content(room, kind, { ...content, ch })
  }

  private content(room: string, t: string, c: Record<string, unknown>, poll?: PollReq) {
    return messages.content(ctx(this), room, t, c, poll)
  }

  private rootOf(
    rec: EventRecord,
    get: (id: string) => Promise<EventRecord | undefined> = id => this.db.get('events', id)
  ): Promise<string | null> {
    return messages.rootOf(ctx(this), rec, get)
  }

  markRead(room: string, ch: string, drop: Readonly<Record<string, number>> = {}) {
    return messages.markRead(ctx(this), room, ch, drop)
  }

  readChannel(
    room: string,
    ch: string,
    pings: readonly { id: string; thread: string }[],
    counts: Readonly<Record<string, number>> = this.messages.threadCounts(room, ch)
  ) {
    return messages.readChannel(ctx(this), room, ch, pings, counts)
  }

  inboxDisplay(pings: readonly PingRec[]) {
    return views.inboxDisplay(ctx(this), pings)
  }

  pingCountsChanged(room: RoomRecord) {
    const current = this.rooms.get(room.id)
    if (!current) return
    this.rooms.set(room.id, { ...current, chans: room.chans })
    this.changed(room.id)
  }

  unping(room: string, ch: string, n: number, thread: string | null = null) {
    return messages.unping(ctx(this), room, ch, n, thread)
  }

  typingIn(room: string, ch: string, root: string | null = null) {
    return messages.typingIn(ctx(this), room, ch, root)
  }

  loadChannel(
    room: string,
    ch: string,
    opts: PageOpts & { keep?: (r: EventRecord) => boolean } = {}
  ): Promise<{ messages: P2pMessage[]; more: boolean }> {
    return views.loadChannel(ctx(this), room, ch, opts)
  }

  private pinRows(room: string, pins: EventRecord[]) {
    return views.pinRows(ctx(this), room, pins)
  }

  loadThread(
    room: string,
    root: string,
    opts: { before?: string; after?: string; limit?: number } = {}
  ) {
    return views.loadThread(ctx(this), room, root, opts)
  }

  private rows(room: string, recs: EventRecord[]) {
    return views.rows(ctx(this), room, recs)
  }

  // ----- Search -----

  search(q: SearchQuery, cursor: string | null = null, page: number = this.local.search.page) {
    return search.search(ctx(this), q, cursor, page)
  }

  // The candidates of a query, newest first below `cursor`. Words: from the index, kept for the
  // query's next pages for `search.poolMs` (at most `search.pool`); else by a scan of recent
  // messages.
  private searchCache: {
    key: string
    at: number
    pool: { room: string; id: string; sk: string }[]
    capped: boolean
  } | null = null
}
