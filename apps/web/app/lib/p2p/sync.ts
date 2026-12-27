import { expired } from './disappear'
import { answer, core, type SyncLinkCore } from './core_load'
import { isRecord } from '../bytes'
import { fromB64u } from './canonical'
import type { Contact } from './contacts'
import {
  ancestorsAmong,
  getEvents,
  insertEvent,
  vouched,
  walkBack,
  type DagLimits,
  type Inserted,
} from './dag'
import type { EventRecord, P2pStore, RoomRecord } from './db'
import {
  claimedId,
  redacted,
  validate,
  type CheckedWire,
  type Devices,
  type Wire,
} from './event_v1'
import { isEventId } from './content'
import { readCaps, type Message } from './frames'
import { LOCAL, type Local } from './limits'
import { RateWindow } from './rate'
import { PURGE_PER_MIN } from './purge'
import type { Clock, Session } from './session'
import { malformed, readWith, unentitled, volume } from './strike'
import { anything, arr, bool, guarded, int, obj, str } from '../schema'
import { refusedFor, type Refused } from './refused'
import { P2P_BULK_CAPABILITY, P2P_MESSAGE_MAX, utf8Size } from '../offline/p2p'

// The outcome of checking an event from a peer: stored next, or refused (`Refused`: a strike,
// none for an event of a newer version, or not stored for now).
export type Check = { ok: true; id: string; wire: CheckedWire; revoked: boolean } | Refused

export interface Walked {
  events: EventRecord[]
  more: boolean
  // Not now: the requester isn't let in (yet). It asks again when it hears our heads.
  denied?: boolean
}

// How a room kind serves its events. Each is asked for every request, so a gate always applies to
// what is current.
export interface Serving {
  // A walk back over `prev` links (servers: over the ACL DAG, for `state`), oldest first.
  walk: (
    link: Link,
    from: string[],
    have: string[],
    limit: number,
    bytes: number,
    state: boolean
  ) => Promise<Walked>
  get: (link: Link, ids: string[]) => Promise<EventRecord[]>
  // Whether a live event of ours may go to this link.
  push?: (link: Link, wire: Wire) => boolean
}

// Room sync over a session: `heads` announces the frontier, `want` and `get`
// pull what is missing, `push` carries live events, `ack` confirms what was stored (delivery).
// Flow control is credit based on both sides: we keep at most `requests` pulls outstanding, each
// answer is capped at `responseBytes`, and live pushes wait for acks once `pushBytes` are in
// flight. A peer that sends more than it was granted is struck, never queued without bound.

export const SYNC = {
  requests: 4,
  responseBytes: 192 * 1024,
  wantLimit: 200,
  getIds: 100,
  fromMax: 20,
  headsMax: 50,
  acksMax: 200,
  pushEvents: 16,
  pushBytes: 256 * 1024,
  // What a peer may have queued with us before it counts as flooding.
  pushQueueEvents: 64,
  pushQueueBytes: 512 * 1024,
}

// With limits.ts `sync`.
export type SyncLimits = typeof SYNC & Local['sync']

// How often a typer says so again while they type: under half of the window a typer is shown
// for (`typingMs`), so one late frame doesn't hide them.
export const typingResendMs = (windowMs: number) => Math.floor((windowMs * 3) / 8)

// How a stored event reached this device: in a peer's own push, or in the answer to a request.
export type Delivery = 'push' | 'sync'

export interface SyncDeps {
  store: P2pStore
  clock: Clock
  me: () => string
  devices: (ik: string) => Devices | null
  contact: (ik: string) => Contact | undefined
  // DMs: the room a ready session with a mutual contact links at once. Servers link rooms one by
  // one (gossip.ts) and leave it out.
  roomOf?: (ik: string) => string
  // Message types get this prefix ('' for DMs), so two kinds of rooms share a session.
  prefix?: string
  // Whether the peer of a link may still talk about its room (DMs: a mutual contact).
  allowed?: (link: Link) => boolean
  // DMs strike messages about a room the link isn't for; servers ignore them (a link may have
  // just closed on one side, or the other side's state may lag).
  strict?: boolean
  // Checks an event from a peer (DMs: the two members and their devices).
  check?: (link: Link, raw: unknown) => Promise<Check>
  // Servers: the checks of a whole answer at once, off the page (null: check one by one).
  checkAll?: (link: Link, raws: unknown[]) => Promise<Check[] | null>
  claimedId?: (raw: unknown) => string | null
  // Stores a checked event (DMs: insertEvent with the conversation's caps).
  insert?: (link: Link, id: string, wire: CheckedWire, receivedAt: number) => Promise<Inserted>
  // Servers: stores the events of one answer in turn, and brings what follows from them up to
  // date once, when the answer is in (`done`), instead of after each.
  batch?: (link: Link) => InsertBatch
  serving?: Serving
  checkpoints?: CpServing
  // Servers: the ACL heads, sent with `heads` and pulled first, and ACL events we wait for (the
  // missing parents of pending events); every ACL event id held, for set reconciliation.
  stateHeads?: (room: string) => Promise<string[]>
  stateIds?: (room: string) => Promise<string[]>
  stateWanted?: (room: string) => string[]
  // A peer sent its heads (servers: moderation waits for a fresh exchange).
  onHeads?: (link: Link) => void
  // Called after the batch lock is released, before acknowledging new events. `via`: the frame
  // that brought them, a peer's own push or the answer to a request.
  onStored: (room: string, from: string, added: Inserted[], via: Delivery) => void | Promise<void>
  onDelivered: (room: string, ids: string[]) => void
  // `thread`: typing in the thread of that root.
  onTyping: (room: string, ik: string, on: boolean, thread?: string | null) => void
  // Called when a room's sync state changes (gaps, outstanding pulls).
  onState?: (room: string) => void
  limits?: Partial<SyncLimits>
  // The room store's limits now (DMs: the budgets their events are stored within; both: walks).
  dag: () => DagLimits
  continueHistory?: (room: RoomRecord) => Promise<boolean>
  inbox?: Local['inbox']
  // The browser refused to store more (quota): true when it happens, false once a write works.
  onQuota?: (full: boolean) => void
  quotaFull?: () => boolean
  // Runs before each batch is stored; lets a test stand in for a slow device.
  pace?: () => Promise<void>
}

// Checkpoint transfers (server/checkpoints.ts): what we serve to joiners, a chunk at a time, and
// what we want as one.
export interface CpServing {
  // We serve one for `room` (our heads say so: 'cp').
  has: (room: string) => boolean
  // Chunk `at` of ours and how many there are; null: none now.
  chunk: (room: string, at: number) => { n: number; data: string } | null
  // We want one for `room` now (we hold none of its history).
  wanted: (room: string) => boolean
  // One for `room` is coming or being taken in: its state pulls wait.
  busy: (room: string) => boolean
  // Chunk `at` of `n` from `from` arrived (n 0: it has none): the next to ask for, or null (done,
  // or given up: we sync as without one).
  take: (room: string, from: string, at: number, n: number, data: string) => number | null
}

export interface InsertBatch {
  many: (
    checks: Check[],
    now: number
  ) => Promise<{ stored: Extract<Inserted, { status: 'new' }>[]; singles: number }>
  insert: (id: string, wire: CheckedWire, receivedAt: number) => Promise<Inserted>
  done: () => Promise<void>
}

export const isQuotaError = (e: unknown) =>
  typeof e === 'object' && e !== null && (e as { name?: unknown }).name === 'QuotaExceededError'

interface Pushed {
  id: string
  bytes: number
}

export class Link {
  work: Promise<void> = Promise.resolve()
  // Bytes of received sync messages waiting for or in processing.
  backlog = 0
  maxBacklog = 0
  readonly protocol: SyncLinkCore
  get inFlight() {
    return answer<Pushed[]>(this.protocol.inFlight())
  }
  get peerHd() {
    return this.protocol.hd()
  }
  readonly unavailable = { has: (id: string) => this.protocol.unavailable(id) }
  waiting: { id: string; wire: Wire; until?: number }[] = []
  pushTimes = new RateWindow(60_000, Infinity)
  ballotTimes = new RateWindow(60_000, Infinity)
  purgeTimes = new RateWindow(60_000, Infinity)
  stateTimes = new RateWindow(60_000, Infinity)
  devices = ''
  peerHeads: string[] = []
  peerState: string[] = []
  // Capabilities advertised in the peer's heads/hello. Unknown capabilities
  // are retained for forward compatibility, but only bulk1 is acted on here.
  peerCaps: string[] = []
  // One bulk walk per link. It still consumes one of protocol's four pull
  // credits because it uses the regular want/events frames.
  bulkInFlight = new Set<number>()
  lastKeptCount = 0
  headsQueued = false
  headsTimer: unknown = null
  // The other side said its storage is full: no live pushes until peerFullMs passed.
  peerFull: unknown = null
  closed = false

  constructor(
    readonly session: Session,
    readonly ik: string,
    readonly room: string,
    limits: SyncLimits
  ) {
    this.protocol = new (core().SyncLink)(
      JSON.stringify({
        requests: limits.requests,
        responseBytes: limits.responseBytes,
        wantLimit: limits.wantLimit,
        getIds: limits.getIds,
        fromMax: limits.fromMax,
        headsMax: limits.headsMax,
        headsAnswerMs: limits.headsAnswerMs,
        horizon: limits.horizon,
        pullLinks: limits.pullLinks,
        rangesHeads: limits.rangesHeads,
        pushEvents: limits.pushEvents,
        pushBytes: limits.pushBytes,
        pushQueueEvents: limits.pushQueueEvents,
        pushQueueBytes: limits.pushQueueBytes,
      })
    )
  }
}

const isRid = (x: unknown): x is number => Number.isSafeInteger(x) && (x as number) > 0

const eventIds = (max: number) => arr(guarded(isEventId, 'an event id'), { max })

const typingFrame = obj({ on: bool, thread: guarded(isEventId, 'an event id').optional() })

const checkpointAsk = obj({ at: int({ min: 0 }) })

// The frames whose list lengths follow this node's limits.
const listFrames = (limits: SyncLimits) => ({
  get: obj({ ids: eventIds(limits.getIds) }),
  want: obj({
    from: eventIds(limits.fromMax),
    have: eventIds(limits.fromMax),
    limit: int({ min: 1 }),
    state: anything.optional(),
    hf: anything.optional(),
    bulk: bool.optional(),
  }),
  ack: obj({
    ids: eventIds(limits.acksMax),
    drop: eventIds(limits.acksMax).optional(),
    full: eventIds(limits.acksMax).optional(),
    later: eventIds(limits.acksMax).optional(),
  }),
  lateAck: obj({ ids: eventIds(limits.acksMax).optional() }),
  heads: obj({
    hd: guarded(isDigest, 'a digest').optional(),
    heads: eventIds(limits.headsMax).optional(),
    state: eventIds(limits.headsMax).optional(),
    ha: eventIds(limits.headsMax).optional(),
    hr: eventIds(limits.headsMax).optional(),
    sa: eventIds(limits.headsMax).optional(),
    sr: eventIds(limits.headsMax).optional(),
  }),
  checkpoint: obj({ n: int({ min: 0 }), data: str({ max: limits.responseBytes }) }),
})

// What this version adds: 'hd', a digest of the lists in `heads` frames and changes against the
// last frame on the link; servers, 'rs': ACL state reconciled by ranges (reconcile.ts), and 'cp':
// a checkpoint served to joiners (`cpq` asks for a chunk, `cp` carries it).
export const SYNC_CAPS = ['hd', 'rs', 'hf']
// The sorted heads and state heads with their counts.
export const headsDigest = (heads: readonly string[], state: readonly string[]) =>
  core().headsDigest(JSON.stringify({ heads, state }))

const fields = (text: string) => answer<Record<string, unknown>>(text)
const isDigest = (x: unknown): x is string => {
  if (typeof x !== 'string' || x.length !== 43) return false
  try {
    return fromB64u(x).length === 32
  } catch {
    return false
  }
}
const prevsOf = (w: unknown): string[] => {
  const p = (w as { ev?: { prev?: unknown } } | null)?.ev?.prev
  return Array.isArray(p) ? p.filter((x): x is string => typeof x === 'string') : []
}

// The same ballot travels in the DM v1 and room v2 envelopes. Rate limits here affect this
// local link only. A peer can retry the signed event on its next sync.
const ballotWire = (raw: unknown) =>
  isRecord(raw) && isRecord(raw.ev) && (raw.ev.type === 'ballot' || raw.ev.t === 'ballot')

// A purge in either envelope. Past the pace a link takes, it waits for the next sync.
const purgeWire = (raw: unknown) =>
  isRecord(raw) && isRecord(raw.ev) && (raw.ev.type === 'purge' || raw.ev.t === 'purge')

const wireSize = (w: unknown) => {
  try {
    return JSON.stringify(w).length
  } catch {
    return Infinity
  }
}

export class Sync {
  readonly limits: SyncLimits
  private readonly frames: ReturnType<typeof listFrames>
  // Links per session, one per room the session syncs.
  private links = new Map<Session, Map<string, Link>>()
  // Pushes of ours still unacknowledged when their link closed, by session and room: an ack still
  // coming there counts for those only.
  private closedOn = new WeakMap<Session, Map<string, { ik: string; ids: Set<string> }>>()
  // Ids a pull asks for, per room: the link asking, until when. Another link doesn't ask for
  // them meanwhile, and a state pull of another link names them as held (its walk stops there).
  private flying = new Map<string, Map<string, { link: Link; until: number }>>()
  // The link a room's checkpoint comes from while it does (state pulls wait).
  private cpFrom = new Map<string, Link>()
  private headsTimers = new Map<string, unknown>()
  private bulkLinks = new Map<string, { at: number; bytes: number; last: number }>()
  private bulkNode = { at: 0, bytes: 0 }
  private t: (name: string) => string

  constructor(private deps: SyncDeps) {
    this.limits = { ...SYNC, ...LOCAL.sync, ...deps.limits }
    this.frames = listFrames(this.limits)
    const prefix = deps.prefix ?? ''
    this.t = name => prefix + name
  }

  // ----- Sessions -----

  attach(s: Session) {
    s.on(this.t('heads'), m => this.onHeads(m, s))
    s.on(this.t('rs'), m => this.onRs(m, s))
    s.on(this.t('rsa'), m => this.onRsa(m, s))
    s.on(this.t('want'), m => this.onWant(m, s))
    s.on(this.t('get'), m => this.onGet(m, s))
    s.on(this.t('events'), m => this.onEvents(m, s))
    s.on(this.t('push'), m => this.onPush(m, s))
    s.on(this.t('ack'), m => this.onAck(m, s))
    s.on(this.t('typing'), m => this.onTypingMsg(m, s))
    s.on(this.t('cpq'), m => this.onCpq(m, s))
    s.on(this.t('cp'), m => this.onCp(m, s))
  }

  ready(s: Session) {
    const ik = s.remote?.ik
    const { roomOf } = this.deps
    if (!ik || !roomOf || !this.mutual(ik)) return
    this.link(s, roomOf(ik))
  }

  // Starts syncing `room` over a ready session.
  link(s: Session, room: string) {
    const ik = s.remote?.ik
    if (!ik || s.state !== 'ready') return null
    let byRoom = this.links.get(s)
    if (!byRoom) {
      byRoom = new Map()
      this.links.set(s, byRoom)
      s.onClose(() => this.drop(s))
    }
    const have = byRoom.get(room)
    if (have) return have
    const link = new Link(s, ik, room, this.limits)
    byRoom.set(room, link)
    this.closedOn.get(s)?.delete(room)
    void this.sendHeads(link)
    this.deps.onState?.(room)
    return link
  }

  unlink(s: Session, room: string) {
    const link = this.links.get(s)?.get(room)
    if (link) this.close(link)
  }

  private close(link: Link) {
    if (link.closed) return
    link.closed = true
    if (this.cpFrom.get(link.room) === link) this.cpDone(link, true)
    // What it was pulling, another link asks for.
    const fl = this.flying.get(link.room)
    if (fl) {
      for (const [id, f] of fl) if (f.link === link) fl.delete(id)
      if (!fl.size) this.flying.delete(link.room)
      for (const other of this.linksOf(link.room))
        if (other !== link && !other.closed) void this.fillGaps(other).catch(() => {})
    }
    if (link.inFlight.length) {
      const closed = this.closedOn.get(link.session) ?? new Map()
      closed.set(link.room, { ik: link.ik, ids: new Set(link.inFlight.map(p => p.id)) })
      this.closedOn.set(link.session, closed)
    }
    if (link.headsTimer !== null) this.deps.clock.clear(link.headsTimer)
    if (link.peerFull !== null) this.deps.clock.clear(link.peerFull)
    const byRoom = this.links.get(link.session)
    byRoom?.delete(link.room)
    if (byRoom && !byRoom.size) this.links.delete(link.session)
    this.deps.onTyping(link.room, link.ik, false)
    this.deps.onState?.(link.room)
  }

  private drop(s: Session) {
    for (const link of [...(this.links.get(s)?.values() ?? [])]) this.close(link)
    this.links.delete(s)
  }

  linksOf(room: string) {
    const out: Link[] = []
    for (const byRoom of this.links.values()) {
      const l = byRoom.get(room)
      if (l && !l.closed) out.push(l)
    }
    return out
  }

  // The links of a session.
  linksOn(s: Session) {
    return [...(this.links.get(s)?.values() ?? [])].filter(l => !l.closed)
  }

  linkOf(s: Session, room?: string) {
    const byRoom = this.links.get(s)
    if (!byRoom) return undefined
    return room === undefined ? byRoom.values().next().value : byRoom.get(room)
  }

  online(room: string) {
    return this.linksOf(room).length > 0
  }

  private mutual(ik: string) {
    return this.deps.contact(ik)?.state === 'mutual'
  }

  private allowed(link: Link) {
    return this.deps.allowed ? this.deps.allowed(link) : this.mutual(link.ik)
  }

  private strict() {
    return this.deps.strict ?? true
  }

  // The link for a message from `s`, or null when it may not talk about `room` (a strike for
  // DMs).
  private linkFor(s: Session, room: unknown): Link | null {
    const byRoom = this.links.get(s)
    if (!byRoom) return null
    const link = typeof room === 'string' ? byRoom.get(room) : undefined
    if (!link || link.closed || !this.allowed(link)) {
      if (this.strict()) s.strike(unentitled('room'))
      return null
    }
    return link
  }

  private queue(link: Link, bytes: number, fn: () => Promise<void>) {
    link.backlog += bytes
    link.maxBacklog = Math.max(link.maxBacklog, link.backlog + link.session.queued)
    link.work = link.work
      .then(() => (link.closed ? undefined : fn()))
      .catch(() => {})
      .finally(() => {
        link.backlog -= bytes
      })
  }

  private send(link: Link, msg: Message) {
    if (link.closed) return
    void link.session.send(msg).catch(() => {})
  }

  // ----- Heads -----

  // Our heads to the peer: in full, or to a peer that takes them, as changes against the last
  // frame on the link (`whole`: in full anyway, as asked).
  private async sendHeads(link: Link, ask = false, whole = false) {
    const room = await this.deps.store.room(link.room)
    const heads = (room?.heads ?? []).map(h => h.id).slice(0, this.limits.headsMax)
    const state = this.deps.stateHeads
      ? (await this.deps.stateHeads(link.room)).slice(0, this.limits.headsMax)
      : []
    if (link.closed) return
    const frame = link.protocol.announce(
      JSON.stringify({ heads, state }),
      JSON.stringify({
        whole,
        ask,
        state: !!this.deps.stateHeads,
        rs: !!this.deps.stateIds,
        cp: !!this.deps.checkpoints?.has(link.room),
      })
    )
    this.send(link, {
      t: this.t('heads'),
      room: link.room,
      caps: [P2P_BULK_CAPABILITY, ...SYNC_CAPS],
      ...fields(frame),
    })
  }

  // After new events, every session of the room hears the new frontier (debounced).
  announce(room: string) {
    if (this.headsTimers.has(room)) return
    this.headsTimers.set(
      room,
      this.deps.clock.set(() => {
        this.headsTimers.delete(room)
        for (const l of this.linksOf(room)) void this.sendHeads(l)
      }, this.limits.headsDebounceMs)
    )
  }

  // Asks every peer of the room for its heads now (a fresh exchange), sending ours.
  exchange(room: string) {
    for (const l of this.linksOf(room)) void this.sendHeads(l, true)
  }

  private onHeads(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    const caps = readCaps(m.caps)
    const read = readWith(this.frames.heads, m, 'heads')
    if ('unknown' in read) return
    if (!caps || 'strike' in read) return s.strike(malformed('heads'))
    const result = link.protocol.receive(
      JSON.stringify({ ...read.v, caps, ask: m.ask === true }),
      this.deps.clock.now()
    )
    if (result === 'malformed') return s.strike(malformed('heads'))
    // A missing or reordered delta needs the peer's complete lists.
    if (result === 'ask') return void this.sendHeads(link, true)
    const { heads, state } = answer<{ heads: string[]; state: string[] }>(link.protocol.peer())
    link.peerHeads = heads
    link.peerState = state
    link.peerCaps = caps
    if (result === 'answer') void this.sendHeads(link, false, true)
    this.deps.onHeads?.(link)
    if (
      link.protocol.cp() &&
      !this.cpFrom.has(link.room) &&
      this.deps.checkpoints?.wanted(link.room)
    )
      this.askCp(link, 0)
    // One check at a time: a burst of heads frames costs one walk, with the newest heads.
    if (link.headsQueued) return
    link.headsQueued = true
    this.queue(link, 64 * heads.length, async () => {
      link.headsQueued = false
      await this.checkDelivered(link, [...link.peerHeads, ...link.peerState])
      await this.fillGaps(link)
    })
  }

  private async checkDelivered(link: Link, heads: string[]) {
    const pending = (await this.deps.store.outbox(link.room)).filter(
      o => !o.deliveredTo.includes(link.ik)
    )
    if (!pending.length) return
    const found = await ancestorsAmong(
      this.deps.store.db,
      link.room,
      heads,
      new Set(pending.map(o => o.id)),
      this.limits.deliveredWalk
    )
    if (found.size) await this.delivered(link, [...found])
  }

  private delivered(link: Link, ids: string[]) {
    return this.deliveredTo(link.room, link.ik, ids)
  }

  private async deliveredTo(room: string, ik: string, ids: string[]) {
    const tx = this.deps.store.db.transaction('outbox', 'readwrite')
    const marked: string[] = []
    for (const id of ids) {
      const o = await tx.store.get(id)
      if (o && o.room === room && !o.deliveredTo.includes(ik)) {
        await tx.store.put({ ...o, deliveredTo: [...o.deliveredTo, ik] })
        marked.push(id)
      }
    }
    await tx.done
    if (marked.length) this.deps.onDelivered(room, marked)
  }

  // ----- Pulling -----

  // One walk back at a time: the next one starts from what is still missing, so answers don't
  // overlap.
  // Ids another live link of the room is pulling.
  private elsewhere(link: Link, id: string) {
    const f = this.flying.get(link.room)?.get(id)
    return !!f && f.link !== link && !f.link.closed && f.until > this.deps.clock.now()
  }
  private land(link: Link, ids: readonly string[]) {
    const fl = this.flying.get(link.room)
    if (!fl) return
    for (const id of ids) if (fl.get(id)?.link === link) fl.delete(id)
    if (!fl.size) this.flying.delete(link.room)
  }

  private pull(link: Link, from: string[], state = false) {
    if (link.closed) return
    if (state && (this.cpFrom.has(link.room) || this.deps.checkpoints?.busy(link.room))) return
    if (!state && link.protocol.horizon()) return this.deps.onState?.(link.room)
    const others = state
      ? this.linksOf(link.room).filter(l => l !== link && l.protocol.state()).length
      : 0
    const roots = from.filter(id => !this.elsewhere(link, id))
    const useBulk =
      !state &&
      link.peerCaps.includes(P2P_BULK_CAPABILITY) &&
      link.bulkInFlight.size === 0 &&
      typeof link.protocol.beginBulk === 'function'
    const ticket = useBulk
      ? link.protocol.beginBulk(JSON.stringify(roots), this.limits.bulkLimit)
      : link.protocol.begin(JSON.stringify(roots), state, others)
    if (ticket === undefined) return
    const { rid, from: ids } = answer<{ rid: number; from: string[] }>(ticket)
    const now = this.deps.clock.now()
    let fl = this.flying.get(link.room)
    if (!fl) this.flying.set(link.room, (fl = new Map()))
    for (const id of ids) fl.set(id, { link, until: now + this.limits.pullHoldMs })
    // What the other links pull: their walks cover it.
    const theirs = state
      ? [...fl]
          .filter(([, f]) => f.link !== link && !f.link.closed && f.until > now)
          .map(([id]) => id)
      : []
    const send = async () => {
      const room = await this.deps.store.room(link.room)
      const held = state
        ? ((await this.deps.stateHeads?.(link.room)) ?? [])
        : (room?.heads ?? []).map(h => h.id)
      if (link.closed) return
      const want = link.protocol.want(rid, JSON.stringify(held), JSON.stringify(theirs))
      if (want !== undefined) {
        const frame = fields(want)
        // `bulk` is an advisory extension to the regular want/events credit.
        // A legacy peer ignores it because it never advertises bulk1.
        if (useBulk && typeof frame.rid === 'number') link.bulkInFlight.add(frame.rid)
        this.send(link, {
          t: this.t('want'),
          room: link.room,
          ...frame,
          ...(useBulk ? { bulk: true } : {}),
        })
      }
    }
    void send().catch(() => {
      // A failed local read must not keep a credit or block a walk on another link.
      this.land(link, answer<string[]>(link.protocol.finish(rid)))
    })
    this.deps.onState?.(link.room)
  }

  // What the peer has and we don't: its heads, and parents we miss. Ask for them, unless this
  // peer already said it has none of them.
  private async fillGaps(link: Link) {
    if (!this.deps.check) {
      const d = this.deps.devices(link.ik)
      const key = d ? `${d.certs.map(c => c.dk).join()};${d.revocations.length}` : ''
      if (key !== link.devices) {
        link.devices = key
        link.protocol.retry()
      }
    }
    const room = await this.deps.store.room(link.room)
    // Nothing more can be stored: asking would only bring refusals.
    if (this.deps.quotaFull?.()) return
    if (room?.pollWanted?.length) this.fetch(link.room, room.pollWanted)
    if (room?.full) return
    if (this.deps.stateHeads) {
      const ask = [...new Set([...link.peerState, ...(this.deps.stateWanted?.(link.room) ?? [])])]
      const have = new Set((await getEvents(this.deps.store.db, link.room, ask)).map(r => r.id))
      const state = ask.filter(h => !have.has(h) && !link.unavailable.has(h))
      if (link.protocol.pending()) return this.fetchNeed(link)
      if (link.protocol.asking()) return
      // A large, branched frontier is cheaper to reconcile by ranges.
      if (
        state.length &&
        link.protocol.rs() &&
        this.deps.stateIds &&
        link.protocol.reconcile(
          this.deps.clock.now(),
          (await this.deps.stateHeads(link.room)).length
        )
      )
        return this.reconcile(link)
      if (state.length) return this.pull(link, state, true)
    }
    if (link.protocol.held()) return
    const known = new Set(
      (await getEvents(this.deps.store.db, link.room, link.peerHeads)).map(r => r.id)
    )
    const want = [...link.peerHeads.filter(h => !known.has(h)), ...(room?.missing ?? [])].filter(
      id => !link.unavailable.has(id)
    )
    if (want.length) {
      // An explicit download can cross the normal horizon while it still adds
      // kept records. Stop on a skipped branch, a full budget or a revoked scope.
      const count = room?.keptCount ?? 0
      if (
        room &&
        count > link.lastKeptCount &&
        link.protocol.horizon() &&
        this.deps.continueHistory &&
        (await this.deps.continueHistory(room)) &&
        !link.closed &&
        count > link.lastKeptCount
      ) {
        link.lastKeptCount = count
        link.protocol.reset()
      }
      this.pull(link, [...new Set(want)])
    }
    // Caught up: the horizon counts history again from here, not live catch-ups.
    else if (!room?.missing.length) link.protocol.reset()
  }

  // ----- Checkpoints -----

  // Asks for chunk `at`; a peer that doesn't answer within pullHoldMs is given up on.
  private askCp(link: Link, at: number) {
    this.cpFrom.set(link.room, link)
    link.protocol.askCp(at)
    this.send(link, { t: this.t('cpq'), room: link.room, at })
    this.deps.clock.set(() => {
      if (link.protocol.cpAt() === at && this.cpFrom.get(link.room) === link)
        this.cpDone(link, true)
    }, this.limits.pullHoldMs)
  }

  // The checkpoint from `link` is in, or given up on (`lost`): the room's history comes as without
  // one.
  private cpDone(link: Link, lost = false) {
    this.cpFrom.delete(link.room)
    link.protocol.cpDone()
    if (lost) this.deps.checkpoints?.take(link.room, link.ik, 0, 0, '')
    for (const l of this.linksOf(link.room)) void this.fillGaps(l).catch(() => {})
  }

  // A joiner asks for a chunk of our checkpoint: each at most twice per link.
  private onCpq(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    const read = readWith(checkpointAsk, m, 'cpq')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('cpq'))
    const { at } = read.v
    const c = this.deps.checkpoints?.chunk(link.room, at) ?? null
    if (c && !link.protocol.serveCp(c.n)) return s.strike(volume('cpq'))
    this.send(link, {
      t: this.t('cp'),
      room: link.room,
      at,
      n: c?.n ?? 0,
      data: c?.data ?? '',
    })
  }

  private onCp(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    // An answer after we gave up on it is let go; one we never asked for is a strike.
    if (link.protocol.cpLate()) return
    const at = link.protocol.cpAt()
    if (at === undefined || m.at !== at) return s.strike(unentitled('cp'))
    const read = readWith(this.frames.checkpoint, m, 'cp')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('cp'))
    const { n, data } = read.v
    link.protocol.cpDone()
    const next = this.deps.checkpoints?.take(link.room, link.ik, at, n, data) ?? null
    if (next !== null && !link.closed) return this.askCp(link, next)
    this.cpDone(link)
  }

  // ----- Reconciling ACL state by ranges -----

  private async reconcile(link: Link) {
    const ids = await this.deps.stateIds!(link.room)
    if (link.closed || !link.protocol.start(this.deps.clock.now(), JSON.stringify(ids))) return
    this.askRanges(link)
  }

  private askRanges(link: Link) {
    if (link.closed) return
    const question = link.protocol.question()
    if (question === undefined) {
      void this.fillGaps(link).catch(() => {})
      return
    }
    this.send(link, { t: this.t('rs'), room: link.room, ...fields(question) })
  }

  // The ids the run found we lack, a `get` at a time.
  private async fetchNeed(link: Link) {
    if (link.closed) return
    const next = link.protocol.need()
    if (next === undefined) return
    const held = await getEvents(this.deps.store.db, link.room, answer<string[]>(next))
    if (link.closed) return
    const get = link.protocol.fetchNeed(JSON.stringify(held.map(r => r.id)))
    if (get !== undefined) this.send(link, { t: this.t('get'), room: link.room, ...fields(get) })
    else if (!link.protocol.pending()) void this.fillGaps(link).catch(() => {})
  }

  // A question: our ids in each range that differs, or smaller ranges of them.
  private onRs(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    if (!this.deps.stateIds) return s.strike(unentitled('rs'))
    const query = JSON.stringify(m.ranges)
    if (!isRid(m.rid) || !query || !link.protocol.valid(query)) return s.strike(malformed('rs'))
    if (!link.protocol.serve()) return s.strike(volume('requests'))
    const rid = m.rid
    this.queue(link, 256, async () => {
      try {
        const now = this.deps.clock.now()
        const ids = link.protocol.fresh(now)
          ? undefined
          : JSON.stringify(await this.deps.stateIds!(link.room))
        const ranges = link.protocol.answer(now, ids, query)
        if (ranges !== undefined)
          this.send(link, { t: this.t('rsa'), rid, room: link.room, ranges: answer(ranges) })
      } finally {
        link.protocol.served()
      }
    })
  }

  // The answer to our question: settled ranges, and the next question.
  private onRsa(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    if (!isRid(m.rid) || !link.protocol.expects(m.rid)) return s.strike(unentitled('rsa'))
    const ranges = JSON.stringify(m.ranges)
    if (!ranges || !link.protocol.take(m.rid, ranges)) return s.strike(malformed('rsa'))
    this.askRanges(link)
  }

  // Asks one peer of the room for events by id that it hasn't said it lacks (bodies we want
  // back); what comes is checked and stored like any answer. False: no peer to ask now.
  fetch(room: string, ids: string[]) {
    for (const link of this.linksOf(room)) {
      const get = link.protocol.get(JSON.stringify(ids))
      if (get === undefined) continue
      this.send(link, { t: this.t('get'), room, ...fields(get) })
      return true
    }
    return false
  }

  // We may be sent more now (a channel we may view): ask again for what peers didn't send.
  retryGaps(room: string) {
    for (const link of this.linksOf(room)) {
      link.protocol.clear()
      void this.fillGaps(link).catch(() => {})
    }
  }

  // "Load older": one more horizon of history from whoever is online.
  loadOlder(room: string) {
    for (const link of this.linksOf(room)) {
      link.protocol.reset()
      link.protocol.clear()
      void this.fillGaps(link).catch(() => {})
    }
  }

  pulling(room: string) {
    return this.linksOf(room).some(l => l.protocol.pulling())
  }

  // A walk over the ACL DAG is under way (servers: sync progress).
  pullingState(room: string) {
    return this.linksOf(room).some(l => l.protocol.state())
  }

  // Missing history that a peer could still send if asked.
  horizonReached(room: string) {
    return this.linksOf(room).some(l => l.protocol.horizon())
  }

  private onEvents(m: Message, s: Session) {
    const link = typeof m.room === 'string' ? this.links.get(s)?.get(m.room) : undefined
    if (!link || link.closed) return this.strict() ? s.strike(unentitled('room')) : undefined
    const rid = m.rid
    const evs = Array.isArray(m.evs) ? m.evs : null
    if (!isRid(rid) || !evs) return s.strike(unentitled('events'))
    const bytes = wireSize(evs)
    const bulk = link.bulkInFlight.delete(rid)
    if (
      bulk &&
      (evs.length > this.limits.bulkLimit ||
        utf8Size(m) > P2P_MESSAGE_MAX ||
        utf8Size(evs) > this.limits.bulkBytes)
    )
      return s.strike(volume('events'))
    const batch = link.protocol.events(rid, evs.length, bytes, m.more === true, m.denied === true)
    if (batch === 'unentitled') return s.strike(unentitled('events'))
    if (batch === 'volume') return s.strike(volume('events'))
    this.queue(link, bytes, async () => {
      let added: number | undefined
      try {
        if (batch === 'state') await this.stateRate(link, evs.length)
        added = await this.ingest(link, evs, 'sync')
      } finally {
        this.land(link, answer<string[]>(link.protocol.finish(rid, added)))
      }
      await this.fillGaps(link)
      this.deps.onState?.(link.room)
    })
  }

  // DMs: the two members and their devices.
  private async checkDm(link: Link, r: unknown): Promise<Check> {
    const v = validate(r, {
      room: link.room,
      members: [this.deps.me(), link.ik],
      devices: (ik: string) => this.deps.devices(ik),
    })
    if (v.ok) return v
    const id = claimedId(r)
    const sender = (r as { ev?: { sender?: unknown } }).ev?.sender
    // A device of the contact we don't know yet (a move whose cert hasn't reached us): not their
    // fault, and it may be fine once we know it.
    if (v.why === 'device' && sender === link.ik) return { ok: false, later: true, id }
    return refusedFor(v.why, id)
  }

  private insertDm(link: Link, id: string, wire: CheckedWire, now: number) {
    return insertEvent(
      this.deps.store.db,
      id,
      wire,
      now,
      { me: this.deps.me(), peer: link.ik, lim: this.deps.dag() },
      this.deps.inbox
    )
  }

  // Validates and stores events from a peer. Every invalid one of a version this one reads is a
  // strike. The ack says what was stored (`ids`), refused for good (`drop`, also an event of a
  // newer version), refused for lack of space (`full`), and not stored for now (`later`); all of
  // them leave the sender's push window.
  private async ingest(link: Link, raw: unknown[], via: Delivery): Promise<number> {
    await this.deps.pace?.()
    const added: Inserted[] = []
    const acks: string[] = []
    const refused: string[] = []
    const full: string[] = []
    const later: string[] = []
    let quota = false
    const now = this.deps.clock.now()
    const db = this.deps.store.db
    const batch = this.deps.batch?.(link)
    const put = (id: string, wire: CheckedWire) =>
      batch
        ? batch.insert(id, wire, now)
        : this.deps.insert
          ? this.deps.insert(link, id, wire, now)
          : this.insertDm(link, id, wire, now)
    const checks = this.deps.checkAll ? await this.deps.checkAll(link, raw).catch(() => null) : null
    let nextRun = 0
    try {
      for (let i = 0; i < raw.length; i++) {
        const r = raw[i]
        if (link.closed) break
        if (i >= nextRun && batch && checks && !quota && i + 1 < checks.length) {
          let end = i
          while (end < checks.length) {
            const v = checks[end]
            if (!v.ok || v.revoked || ballotWire(v.wire) || purgeWire(v.wire)) break
            end++
          }
          const { stored, singles } =
            end - i > 1 ? await batch.many(checks.slice(i, end), now) : { stored: [], singles: 1 }
          nextRun = i + stored.length + singles
          if (stored.length) {
            for (const result of stored) {
              added.push(result)
              acks.push(result.rec.id)
              link.protocol.retry(JSON.stringify(prevsOf(result.rec.wire)))
            }
            i += stored.length - 1
            continue
          }
        }
        let v: Check
        try {
          v =
            checks?.[i] ??
            (this.deps.check ? await this.deps.check(link, r) : await this.checkDm(link, r))
        } catch {
          v = { ok: false, later: true, id: claimedId(r) }
        }
        if (!v.ok) {
          if (v.later) {
            if (v.id) later.push(v.id)
            if (v.id) link.protocol.later(v.id)
            continue
          }
          // An event of a newer version is dropped like a refused one, at no cost to the sender.
          if (!v.newer) link.session.strike(v.unentitled ? unentitled('event') : malformed('event'))
          if (v.id) {
            refused.push(v.id)
            link.protocol.refuse(v.id)
          }
          continue
        }
        if (ballotWire(v.wire)) {
          if (link.ballotTimes.count(now) >= this.limits.pushPerMin) {
            later.push(v.id)
            continue
          }
          link.ballotTimes.note(now)
        }
        if (purgeWire(v.wire)) {
          if (link.purgeTimes.count(now) >= PURGE_PER_MIN) {
            later.push(v.id)
            continue
          }
          link.purgeTimes.note(now)
        }
        if (quota) {
          full.push(v.id)
          continue
        }
        // A since-revoked device with a time before its revocation: kept only when we have it
        // or a good device of the sender built on it. Otherwise it may be backdated.
        if (v.revoked && !(await this.deps.store.event(v.id))) {
          const revs = this.deps.devices(v.wire.ev.sender)?.revocations ?? []
          const good = (dev: string) => !revs.some(x => x.dk === dev)
          const walk = this.deps.dag().walk
          if (!(await vouched(db, link.room, v.id, v.wire.ev.sender, good, walk))) {
            later.push(v.id)
            link.protocol.later(v.id)
            continue
          }
        }
        let res: Inserted
        try {
          res = await put(v.id, v.wire)
        } catch (e) {
          if (!isQuotaError(e)) {
            later.push(v.id)
            continue
          }
          this.deps.onQuota?.(true)
          quota = true
          full.push(v.id)
          continue
        }
        if (res.status === 'invalid') {
          link.session.strike(unentitled('event'))
          refused.push(v.id)
          link.protocol.refuse(v.id)
        } else if (res.status === 'rejected') {
          refused.push(v.id)
          link.protocol.refuse(v.id)
        } else if (res.status === 'full') {
          full.push(v.id)
          this.deps.onState?.(link.room)
        } else if (res.status === 'quota') {
          // Past its sender's share here: not this peer's fault, and no reason to stop pushing.
          later.push(v.id)
        } else {
          acks.push(v.id)
          if (res.status === 'new') {
            added.push(res)
            link.protocol.retry(JSON.stringify(prevsOf(v.wire)))
          }
        }
      }
    } finally {
      await batch?.done().catch(() => {})
    }
    if (added.length && !quota) this.deps.onQuota?.(false)
    if (added.length) {
      // Room display admission and its counters can still be in flight after event storage.
      // A sender may leave immediately on delivery. Finish that work before sending the ack.
      try {
        await this.deps.onStored(link.room, link.ik, added, via)
      } catch {
        // Observer failure cannot undo an already committed event.
      }
    }
    const max = this.limits.acksMax
    // Also when storing them closed the link (a leave): the sender learns we have them.
    for (let i = 0; i < acks.length; i += max)
      if (link.session.state === 'ready')
        void link.session
          .send({ t: this.t('ack'), room: link.room, ids: acks.slice(i, i + max) })
          .catch(() => {})
    if (refused.length || full.length || later.length) {
      const msg: Message = { t: this.t('ack'), room: link.room, ids: [] }
      if (refused.length) msg.drop = refused.slice(0, max)
      if (full.length) msg.full = full.slice(0, max)
      if (later.length) msg.later = later.slice(0, max)
      this.send(link, msg)
    }
    if (added.length) {
      link.session.useful()
      this.announce(link.room)
    }
    return added.length
  }

  // ----- Serving -----

  private bulkAllowed(link: Link) {
    const now = this.deps.clock.now()
    const key = `${link.ik}:${link.room}`
    const one = this.bulkLinks.get(key)
    const linkBytes = one && now - one.at < 60_000 ? one.bytes : 0
    const nodeBytes = now - this.bulkNode.at < 60_000 ? this.bulkNode.bytes : 0
    if (one && now - one.last < this.limits.bulkGapMs) return false
    return (
      linkBytes < this.limits.bulkLinkBytesPerMin && nodeBytes < this.limits.bulkNodeBytesPerMin
    )
  }

  private bulkSpent(link: Link, bytes: number) {
    const now = this.deps.clock.now()
    const key = `${link.ik}:${link.room}`
    const old = this.bulkLinks.get(key)
    const next =
      old && now - old.at < 60_000
        ? { at: old.at, bytes: old.bytes + bytes, last: now }
        : { at: now, bytes, last: now }
    this.bulkLinks.set(key, next)
    this.bulkNode =
      now - this.bulkNode.at < 60_000
        ? { ...this.bulkNode, bytes: this.bulkNode.bytes + bytes }
        : { at: now, bytes }
  }

  private serve(
    link: Link,
    rid: unknown,
    fn: (bulk: boolean) => Promise<Walked>,
    requestedBulk = false
  ) {
    if (!isRid(rid)) return link.session.strike(malformed('rid'))
    if (!link.protocol.serve()) return link.session.strike(volume('requests'))
    this.queue(link, 256, async () => {
      try {
        // A link serializes serving work. Decide bulk at the point this request reaches the
        // queue, after earlier responses have spent their gap and byte budgets.
        const servedBulk = requestedBulk && this.bulkAllowed(link)
        const { events: found, more, denied } = await fn(servedBulk)
        // A record that didn't open here has no event to send: a peer asks someone else.
        const now = this.deps.clock.now()
        let events = found.filter(e => !e.unreadable && !expired(e, now))
        if (servedBulk) {
          let bytes = 0
          let count = 0
          events = events.filter(event => {
            if (count >= this.limits.bulkLimit) return false
            const next = utf8Size(event.wire) + 1
            if (bytes + next > this.limits.bulkBytes) return false
            bytes += next
            count += 1
            return true
          })
        }
        const message = {
          t: this.t('events'),
          rid,
          room: link.room,
          evs: events.map(e => e.wire),
          more,
          ...(denied ? { denied: true } : {}),
        }
        const sent =
          servedBulk && utf8Size(message) > P2P_MESSAGE_MAX
            ? {
                ...message,
                // Keep the protocol live if a single event is unusually large. The regular
                // response path will return it in a later non-bulk pull.
                evs: [],
                more: true,
              }
            : message
        if (sent !== message) {
          this.send(link, sent)
        } else this.send(link, message)
        if (servedBulk) this.bulkSpent(link, utf8Size(sent))
        if (events.length) link.session.useful()
      } finally {
        link.protocol.served()
      }
    })
  }

  private onWant(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    const read = readWith(this.frames.want, m, 'want')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('want'))
    const { from, hf } = read.v
    const requestedBulk = read.v.bulk === true && link.peerCaps.includes(P2P_BULK_CAPABILITY)
    let have = read.v.have
    const state = read.v.state === true
    if (hf !== undefined) {
      const expanded =
        typeof hf === 'string'
          ? link.protocol.expand(JSON.stringify(from), JSON.stringify(have), hf, state)
          : undefined
      if (expanded === undefined) return s.strike(malformed('want'))
      have = answer<string[]>(expanded)
    }
    this.serve(
      link,
      m.rid,
      bulk => {
        const limit = Math.min(read.v.limit, bulk ? this.limits.bulkLimit : this.limits.wantLimit)
        const bytes = bulk ? this.limits.bulkBytes : this.limits.responseBytes
        return this.deps.serving
          ? this.deps.serving.walk(link, from, have, limit, bytes, state)
          : walkBack(this.deps.store.db, link.room, from, have, limit, bytes, this.deps.dag().walk)
      },
      requestedBulk
    )
  }

  private onGet(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    const read = readWith(this.frames.get, m, 'ids')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('ids'))
    const { ids } = read.v
    this.serve(link, m.rid, async () => {
      const found = this.deps.serving
        ? await this.deps.serving.get(link, ids)
        : await getEvents(this.deps.store.db, link.room, ids)
      const out: EventRecord[] = []
      let size = 0
      for (const r of found) {
        if (!this.deps.serving && r.purged) continue
        const n = wireSize(r.wire)
        if (out.length && size + n > this.limits.responseBytes) return { events: out, more: true }
        size += n
        out.push(r)
      }
      return { events: out, more: false }
    })
  }

  // ----- Live -----

  // A new event of ours: to every session of its room, as far as their windows allow.
  push(room: string, id: string, wire: Wire, until?: number) {
    for (const link of this.linksOf(room)) {
      if (this.deps.serving?.push && !this.deps.serving.push(link, wire)) continue
      link.waiting.push({ id, wire, until })
      this.pump(link)
    }
  }

  // A message deleted before it went out: what still waits goes without its content.
  redactWaiting(room: string, id: string) {
    for (const link of this.linksOf(room))
      link.waiting = link.waiting.map(w => (w.id === id ? { ...w, wire: redacted(w.wire) } : w))
  }

  // Expired records have no place in a live stream, even as redacted headers.
  expireWaiting(room: string, ids: ReadonlySet<string>) {
    for (const link of this.linksOf(room)) link.waiting = link.waiting.filter(w => !ids.has(w.id))
  }

  // Retry: a failed event goes out again on every session of its room.
  resend(room: string, id: string, wire: Wire, until?: number) {
    for (const link of this.linksOf(room)) {
      if (this.deps.serving?.push && !this.deps.serving.push(link, wire)) continue
      if (link.waiting.some(w => w.id === id) || link.inFlight.some(p => p.id === id)) continue
      link.waiting.push({ id, wire, until })
      this.pump(link)
    }
  }

  peerFull(room: string) {
    return this.linksOf(room).some(l => l.peerFull !== null)
  }

  private pump(link: Link) {
    while (link.waiting.length && !link.closed && link.peerFull === null) {
      const next = link.waiting[0]
      if (next.until !== undefined && next.until <= this.deps.clock.now()) {
        link.waiting.shift()
        continue
      }
      const size = wireSize(next.wire)
      if (!link.protocol.push(next.id, size)) return
      link.waiting.shift()
      this.send(link, { t: this.t('push'), room: link.room, ev: next.wire })
    }
  }

  private onPush(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    const bytes = wireSize(m.ev)
    if (!link.protocol.enqueue(bytes)) {
      if (ballotWire(m.ev) && bytes <= this.limits.pushQueueBytes) {
        const id = (this.deps.claimedId ?? claimedId)(m.ev)
        if (id) void this.send(link, { t: this.t('ack'), room: link.room, ids: [], later: [id] })
        return
      }
      return s.strike(volume('push'))
    }
    this.queue(link, bytes, async () => {
      try {
        await this.pushRate(link)
        await this.ingest(link, [m.ev], 'push')
        await this.fillGaps(link)
      } finally {
        link.protocol.processed(bytes)
      }
    })
  }

  // Past statePerMin pulled state events a minute, the next answer waits.
  private async stateRate(link: Link, n: number) {
    const { clock } = this.deps
    for (;;) {
      const now = clock.now()
      const used = link.stateTimes.count(now)
      if (used + n <= this.limits.statePerMin || !link.stateTimes.times.length || link.closed) break
      const wait = 60_000 - (now - link.stateTimes.oldest()!) + 1
      await new Promise<void>(resolve => clock.set(resolve, wait))
    }
    link.stateTimes.note(clock.now(), n)
  }

  // Past pushPerMin live events a minute, the next one waits; its ack (and so the sender's
  // window) waits with it.
  private async pushRate(link: Link) {
    const { clock } = this.deps
    for (;;) {
      const now = clock.now()
      if (link.pushTimes.count(now) < this.limits.pushPerMin || link.closed) break
      const wait = 60_000 - (now - link.pushTimes.oldest()!) + 1
      await new Promise<void>(resolve => clock.set(resolve, wait))
    }
    link.pushTimes.note(clock.now())
  }

  private onAck(m: Message, s: Session) {
    const room = typeof m.room === 'string' ? m.room : null
    const closed = room === null ? undefined : this.closedOn.get(s)?.get(room)
    if (room !== null && closed) return this.lateAck(m, s, room, closed)
    // On a link that is open, an ack counts even when the peer may not talk about the room any
    // more (we left it): it only confirms our own pushes.
    const open = room === null ? undefined : this.links.get(s)?.get(room)
    const link = open && !open.closed ? open : this.linkFor(s, m.room)
    if (!link) return
    const read = readWith(this.frames.ack, m, 'ack')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('ack'))
    const { ids, drop = [], full = [], later = [] } = read.v
    link.protocol.ack(JSON.stringify([...ids, ...drop, ...full, ...later]))
    if (full.length && link.peerFull === null) {
      // Their storage is full: stop pushing for a while; what waits stays in the outbox.
      link.peerFull = this.deps.clock.set(() => {
        link.peerFull = null
        // What was acked `full` left the window: the peer pulls it once it hears our heads.
        void this.sendHeads(link)
        this.pump(link)
      }, this.limits.peerFullMs)
    }
    this.pump(link)
    this.queue(link, 64, async () => {
      await this.delivered(link, ids)
      if (drop.length) await this.failed(link, drop)
      if (full.length || ids.length) await this.notePeerFull(link, full.length > 0)
    })
  }

  // An ack on a link that closed meanwhile: what the peer stored of what we pushed it there.
  private lateAck(m: Message, s: Session, room: string, closed: { ik: string; ids: Set<string> }) {
    const read = readWith(this.frames.lateAck, m, 'ack')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('ack'))
    const ids = read.v.ids ?? []
    const stored = ids.filter(id => closed.ids.delete(id))
    if (!closed.ids.size) this.closedOn.get(s)?.delete(room)
    if (stored.length) void this.deliveredTo(room, closed.ik, stored).catch(() => {})
  }

  // Events the other side refused for good: they show as failed, with Retry and Delete.
  private async failed(link: Link, ids: string[]) {
    const tx = this.deps.store.db.transaction('outbox', 'readwrite')
    let marked = false
    for (const id of ids) {
      const o = await tx.store.get(id)
      if (o && o.room === link.room && !o.deliveredTo.includes(link.ik) && !o.failed) {
        await tx.store.put({ ...o, failed: true })
        marked = true
      }
    }
    await tx.done
    if (marked) this.deps.onState?.(link.room)
  }

  private async notePeerFull(link: Link, full: boolean) {
    const now = this.deps.clock.now()
    const before = await this.deps.store.room(link.room)
    if (!before || !!before.peerFull === full) return
    await this.deps.store.updateRoom(link.room, cur =>
      cur && !!cur.peerFull !== full ? { ...cur, peerFull: full ? now : null } : null
    )
    this.deps.onState?.(link.room)
  }

  // ----- Typing -----

  // `thread`: typing in the thread of that root (a peer without threads shows it as typing in
  // the conversation).
  typing(room: string, on: boolean, thread: string | null = null) {
    for (const link of this.linksOf(room))
      this.send(link, { t: this.t('typing'), room, on, ...(thread ? { thread } : {}) })
  }

  private onTypingMsg(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    const read = readWith(typingFrame, m, 'typing')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(read.strike)
    this.deps.onTyping(link.room, link.ik, read.v.on, read.v.thread ?? null)
  }

  stop() {
    for (const t of this.headsTimers.values()) this.deps.clock.clear(t)
    this.headsTimers.clear()
    for (const s of [...this.links.keys()]) this.drop(s)
    this.links.clear()
  }
}
