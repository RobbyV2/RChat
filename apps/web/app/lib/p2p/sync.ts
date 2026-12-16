import { expired } from './disappear'
import { haveFilter, readHaveFilter } from './have_filter'
import { isRecord } from '../bytes'
import { sha256 } from '../crypto/hash'
import { b64u, fromB64u } from './canonical'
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
import type { EventRecord, P2pStore } from './db'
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
import { answer, ASK_MAX, IdSet, parseRanges, Reconciler } from './reconcile'
import { PURGE_PER_MIN } from './purge'
import type { Clock, Session } from './session'
import { malformed, readWith, unentitled, volume } from './strike'
import { anything, arr, bool, guarded, int, obj, str } from '../schema'
import { refusedFor, type Refused } from './refused'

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

interface Request {
  kind: 'want' | 'get'
  room: string
  from: string[]
  limit: number
  // A walk over the state DAG.
  state: boolean
  filtered?: boolean
  // The answer came and waits to be stored; the credit returns once it is.
  answered: boolean
}

interface Pushed {
  id: string
  bytes: number
}

export class Link {
  work: Promise<void> = Promise.resolve()
  // Bytes of received sync messages waiting for or in processing.
  backlog = 0
  maxBacklog = 0
  requests = new Map<number, Request>()
  serving = 0
  inFlight: Pushed[] = []
  waiting: { id: string; wire: Wire; until?: number }[] = []
  theirPushes = 0
  theirPushBytes = 0
  pushTimes = new RateWindow(60_000, Infinity)
  ballotTimes = new RateWindow(60_000, Infinity)
  purgeTimes = new RateWindow(60_000, Infinity)
  pulled = 0
  stateTimes = new RateWindow(60_000, Infinity)
  unavailable = new Set<string>()
  // Acked `later` here (a device or a vouching head we don't have yet): asked again once it may
  // be stored.
  later = new Set<string>()
  devices = ''
  peerHeads: string[] = []
  peerState: string[] = []
  // The peer takes heads as changes against its last frame from us (it sent `caps` with 'hd'),
  // and the lists that frame left it with.
  peerHf = false
  exactHave = false
  peerHd = false
  sentHeads: string[] | null = null
  sentState: string[] | null = null
  // The peer reconciles ACL state by ranges ('rs'); our run with it, the question in flight, and
  // the ids it found we lack, fetched a batch at a time. Answering: our ids, kept for a while.
  peerRs = false
  rec: Reconciler | null = null
  recRid = 0
  recNeed: string[] = []
  recAt = -Infinity
  recSet: { set: IdSet; at: number } | null = null
  // The peer serves checkpoints ('cp'); the chunk we asked it for, and what it served us of ours.
  peerCp = false
  cpAsked = false
  cpAt: number | null = null
  cpServed = 0
  // The peer said no to history until it sends heads again.
  held = false
  headsQueued = false
  // When we last answered the peer's request for our heads.
  answeredAt = -Infinity
  rid = 0
  headsTimer: unknown = null
  // The other side said its storage is full: no live pushes until peerFullMs passed.
  peerFull: unknown = null
  closed = false

  constructor(
    readonly session: Session,
    readonly ik: string,
    readonly room: string
  ) {}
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
// A peer's ids are kept this long for the questions of one reconciliation.
const REC_KEEP_MS = 30_000

const enc = new TextEncoder()
// The digest a heads frame carries: the sorted heads and state heads with their counts.
export const headsDigest = (heads: readonly string[], state: readonly string[]) =>
  b64u(
    sha256(
      enc.encode(
        `${heads.length}\n${[...heads].sort().join('\n')}\n${state.length}\n${[...state].sort().join('\n')}`
      )
    )
  )
const isDigest = (x: unknown): x is string => {
  if (typeof x !== 'string' || x.length !== 43) return false
  try {
    return fromB64u(x).length === 32
  } catch {
    return false
  }
}
// `cur` from `base`: what to add and remove.
const changes = (base: readonly string[], cur: readonly string[]) => {
  const b = new Set(base)
  const c = new Set(cur)
  return { add: cur.filter(x => !b.has(x)), del: base.filter(x => !c.has(x)) }
}
// `base` with a frame's changes, in order: kept ones, then the added ones.
const applied = (base: readonly string[], add: readonly string[], del: readonly string[]) => {
  const d = new Set(del)
  const out = base.filter(x => !d.has(x))
  for (const x of add) if (!out.includes(x)) out.push(x)
  return out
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
    const link = new Link(s, ik, room)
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
    const msg: Message = { t: this.t('heads'), room: link.room, hd: headsDigest(heads, state) }
    const h = link.sentHeads && changes(link.sentHeads, heads)
    const st = link.sentState && changes(link.sentState, state)
    const size = (c: { add: string[]; del: string[] }) => c.add.length + c.del.length
    if (link.peerHd && !whole && h && st && size(h) + size(st) < heads.length + state.length) {
      if (h.add.length) msg.ha = h.add
      if (h.del.length) msg.hr = h.del
      if (st.add.length) msg.sa = st.add
      if (st.del.length) msg.sr = st.del
    } else {
      msg.heads = heads
      if (this.deps.stateHeads) msg.state = state
    }
    const caps = this.deps.stateIds ? SYNC_CAPS : SYNC_CAPS.filter(c => c !== 'rs')
    msg.caps = this.deps.checkpoints?.has(link.room) ? [...caps, 'cp'] : caps
    if (ask) msg.ask = true
    link.sentHeads = heads
    link.sentState = state
    this.send(link, msg)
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
    const max = this.limits.headsMax
    const caps = readCaps(m.caps)
    const read = readWith(this.frames.heads, m, 'heads')
    if ('unknown' in read) return
    if (!caps || 'strike' in read) return s.strike(malformed('heads'))
    const f = read.v
    if (caps.includes('hf')) link.peerHf = true
    if (caps.includes('hd')) link.peerHd = true
    if (caps.includes('rs')) link.peerRs = true
    link.peerCp = caps.includes('cp')
    let heads: string[] | null
    let state: string[] | null
    if (f.heads !== undefined || f.hd === undefined) {
      heads = f.heads ?? null
      state = f.state ?? []
    } else {
      // Changes against the last frame we took on this link, checked against its digest.
      heads = applied(link.peerHeads, f.ha ?? [], f.hr ?? [])
      state = applied(link.peerState, f.sa ?? [], f.sr ?? [])
      if (heads.length > max || state.length > max || headsDigest(heads, state) !== f.hd) {
        // Out of step (a frame we missed, or a peer that lost track): its full lists, once.
        void this.sendHeads(link, true)
        return
      }
    }
    if (!heads || !state) return s.strike(malformed('heads'))
    link.peerHeads = heads
    link.peerState = state
    link.held = false
    // Asked for ours: answered at most once per headsAnswerMs per link, in full.
    const now = this.deps.clock.now()
    if (m.ask === true && now - link.answeredAt >= this.limits.headsAnswerMs) {
      link.answeredAt = now
      void this.sendHeads(link, false, true)
    }
    this.deps.onHeads?.(link)
    if (link.peerCp && !this.cpFrom.has(link.room) && this.deps.checkpoints?.wanted(link.room))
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
    if (link.closed || link.requests.size >= this.limits.requests) return
    if (state && (this.cpFrom.has(link.room) || this.deps.checkpoints?.busy(link.room))) return
    if ([...link.requests.values()].some(r => r.kind === 'want')) return
    if (!state && link.pulled >= this.limits.horizon) return this.deps.onState?.(link.room)
    // State pulls spread over at most `pullLinks` links at once.
    if (
      state &&
      this.linksOf(link.room).filter(
        l => l !== link && [...l.requests.values()].some(r => r.kind === 'want' && r.state)
      ).length >= this.limits.pullLinks
    )
      return
    const ids = from.filter(id => !this.elsewhere(link, id)).slice(0, this.limits.fromMax)
    if (!ids.length) return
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
    const rid = ++link.rid
    const limit = state
      ? this.limits.wantLimit
      : Math.min(this.limits.wantLimit, this.limits.horizon - link.pulled)
    link.requests.set(rid, {
      kind: 'want',
      room: link.room,
      from: ids,
      limit,
      answered: false,
      state,
    })
    const send = async () => {
      const room = await this.deps.store.room(link.room)
      const held = state
        ? ((await this.deps.stateHeads?.(link.room)) ?? [])
        : (room?.heads ?? []).map(h => h.id)
      const half = this.limits.fromMax >> 1
      const have = [...theirs.slice(0, half), ...held].slice(0, this.limits.fromMax)
      const msg: Message = {
        t: this.t('want'),
        rid,
        room: link.room,
        from: ids,
        have,
        limit,
      }
      // The other device already has our advertised heads. A compact membership test lets
      // its walk use more of them than fit in the exact list. Explicit parallel pulls stay exact.
      if (link.peerHf && !link.exactHave && held.length >= 4) {
        const req = link.requests.get(rid)
        if (!req) return
        req.filtered = true
        msg.hf = haveFilter(held.slice(0, this.limits.headsMax))
        msg.have = [...theirs.slice(0, half), held[0]]
      }
      if (state) msg.state = true
      this.send(link, msg)
    }
    void send().catch(() => {})
    this.deps.onState?.(link.room)
  }

  // Events acked `later` that may be stored now: a stored child vouches for them, or the
  // contact's devices changed.
  private retryLater(link: Link, ids: Iterable<string>) {
    for (const id of ids) if (link.later.delete(id)) link.unavailable.delete(id)
  }

  // What the peer has and we don't: its heads, and parents we miss. Ask for them, unless this
  // peer already said it has none of them.
  private async fillGaps(link: Link) {
    if (!this.deps.check) {
      const d = this.deps.devices(link.ik)
      const key = d ? `${d.certs.map(c => c.dk).join()};${d.revocations.length}` : ''
      if (key !== link.devices) {
        link.devices = key
        this.retryLater(link, [...link.later])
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
      if (link.recNeed.length) return this.fetchNeed(link)
      if (link.rec) return
      // A member whose state has many heads can't say what it holds in a `want` (a walk would
      // send most of it again): by ranges. One run per REC_KEEP_MS per link; what it couldn't
      // bring is walked for.
      if (
        state.length &&
        link.peerRs &&
        this.deps.stateIds &&
        (await this.deps.stateHeads(link.room)).length > this.limits.rangesHeads &&
        this.deps.clock.now() - link.recAt > REC_KEEP_MS
      )
        return this.reconcile(link)
      if (state.length) return this.pull(link, state, true)
    }
    if (link.held) return
    const known = new Set(
      (await getEvents(this.deps.store.db, link.room, link.peerHeads)).map(r => r.id)
    )
    const want = [...link.peerHeads.filter(h => !known.has(h)), ...(room?.missing ?? [])].filter(
      id => !link.unavailable.has(id)
    )
    if (want.length) this.pull(link, [...new Set(want)])
    // Caught up: the horizon counts history again from here, not live catch-ups.
    else if (!room?.missing.length) link.pulled = 0
  }

  // ----- Checkpoints -----

  // Asks for chunk `at`; a peer that doesn't answer within pullHoldMs is given up on.
  private askCp(link: Link, at: number) {
    this.cpFrom.set(link.room, link)
    link.cpAsked = true
    link.cpAt = at
    this.send(link, { t: this.t('cpq'), room: link.room, at })
    this.deps.clock.set(() => {
      if (link.cpAt === at && this.cpFrom.get(link.room) === link) this.cpDone(link, true)
    }, this.limits.pullHoldMs)
  }

  // The checkpoint from `link` is in, or given up on (`lost`): the room's history comes as without
  // one.
  private cpDone(link: Link, lost = false) {
    this.cpFrom.delete(link.room)
    link.cpAt = null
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
    if (c && ++link.cpServed > 2 * c.n) return s.strike(volume('cpq'))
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
    if (link.cpAt === null && link.cpAsked) return
    if (link.cpAt === null || m.at !== link.cpAt) return s.strike(unentitled('cp'))
    const read = readWith(this.frames.checkpoint, m, 'cp')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('cp'))
    const { n, data } = read.v
    const at = link.cpAt
    link.cpAt = null
    const next = this.deps.checkpoints?.take(link.room, link.ik, at, n, data) ?? null
    if (next !== null && !link.closed) return this.askCp(link, next)
    this.cpDone(link)
  }

  // ----- Reconciling ACL state by ranges -----

  private async reconcile(link: Link) {
    const ids = await this.deps.stateIds!(link.room)
    if (link.closed || link.rec) return
    link.recAt = this.deps.clock.now()
    link.rec = new Reconciler(new IdSet(ids))
    this.askRanges(link)
  }

  private askRanges(link: Link) {
    const rec = link.rec
    if (!rec || link.closed) return
    const q = rec.next()
    if (!q) {
      link.rec = null
      link.recNeed = [...rec.need].filter(id => !link.unavailable.has(id))
      void this.fillGaps(link).catch(() => {})
      return
    }
    link.recRid = ++link.rid
    this.send(link, { t: this.t('rs'), rid: link.recRid, room: link.room, ranges: q })
  }

  // The ids the run found we lack, a `get` at a time.
  private async fetchNeed(link: Link) {
    if (link.closed || [...link.requests.values()].some(r => r.kind === 'get')) return
    const held = new Set(
      (
        await getEvents(this.deps.store.db, link.room, link.recNeed.slice(0, this.limits.getIds))
      ).map(r => r.id)
    )
    link.recNeed = link.recNeed.filter(id => !held.has(id) && !link.unavailable.has(id))
    const ids = link.recNeed.splice(0, this.limits.getIds)
    if (!ids.length) return void this.fillGaps(link).catch(() => {})
    const rid = ++link.rid
    link.requests.set(rid, {
      kind: 'get',
      room: link.room,
      from: ids,
      limit: ids.length,
      answered: false,
      state: false,
    })
    this.send(link, { t: this.t('get'), rid, room: link.room, ids })
  }

  // A question: our ids in each range that differs, or smaller ranges of them.
  private onRs(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    if (!this.deps.stateIds) return s.strike(unentitled('rs'))
    const ranges = parseRanges(m.ranges, ASK_MAX)
    if (!isRid(m.rid) || !ranges) return s.strike(malformed('rs'))
    if (link.serving >= this.limits.requests) return s.strike(volume('requests'))
    link.serving += 1
    const rid = m.rid
    this.queue(link, 256, async () => {
      try {
        const now = this.deps.clock.now()
        if (!link.recSet || now - link.recSet.at > REC_KEEP_MS)
          link.recSet = { set: new IdSet(await this.deps.stateIds!(link.room)), at: now }
        this.send(link, {
          t: this.t('rsa'),
          rid,
          room: link.room,
          ranges: answer(link.recSet.set, ranges),
        })
      } finally {
        link.serving -= 1
      }
    })
  }

  // The answer to our question: settled ranges, and the next question.
  private onRsa(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    if (!link.rec || m.rid !== link.recRid) return s.strike(unentitled('rsa'))
    const ranges = parseRanges(m.ranges)
    if (!ranges) return s.strike(malformed('rsa'))
    link.rec.take(ranges)
    link.recRid = 0
    this.askRanges(link)
  }

  // Asks one peer of the room for events by id that it hasn't said it lacks (bodies we want
  // back); what comes is checked and stored like any answer. False: no peer to ask now.
  fetch(room: string, ids: string[]) {
    for (const link of this.linksOf(room)) {
      if (link.closed || link.requests.size >= this.limits.requests) continue
      const pending = new Set(
        [...link.requests.values()].flatMap(r => (r.kind === 'get' ? r.from : []))
      )
      const want = ids
        .filter(id => !link.unavailable.has(id) && !pending.has(id))
        .slice(0, this.limits.getIds)
      if (!want.length) continue
      const rid = ++link.rid
      link.requests.set(rid, {
        kind: 'get',
        room,
        from: want,
        limit: want.length,
        answered: false,
        state: false,
      })
      this.send(link, { t: this.t('get'), rid, room, ids: want })
      return true
    }
    return false
  }

  // We may be sent more now (a channel we may view): ask again for what peers didn't send.
  retryGaps(room: string) {
    for (const link of this.linksOf(room)) {
      link.unavailable.clear()
      void this.fillGaps(link).catch(() => {})
    }
  }

  // "Load older": one more horizon of history from whoever is online.
  loadOlder(room: string) {
    for (const link of this.linksOf(room)) {
      link.pulled = 0
      link.unavailable.clear()
      void this.fillGaps(link).catch(() => {})
    }
  }

  pulling(room: string) {
    return this.linksOf(room).some(l => l.requests.size > 0)
  }

  // A walk over the ACL DAG is under way (servers: sync progress).
  pullingState(room: string) {
    return this.linksOf(room).some(l => [...l.requests.values()].some(r => r.state))
  }

  // Missing history that a peer could still send if asked.
  horizonReached(room: string) {
    return this.linksOf(room).some(l => l.pulled >= this.limits.horizon)
  }

  private onEvents(m: Message, s: Session) {
    const link = typeof m.room === 'string' ? this.links.get(s)?.get(m.room) : undefined
    if (!link || link.closed) return this.strict() ? s.strike(unentitled('room')) : undefined
    const rid = m.rid
    const req = isRid(rid) ? link.requests.get(rid) : undefined
    const evs = Array.isArray(m.evs) ? m.evs : null
    // Only answers we asked for, once, within the size we granted.
    if (!req || req.answered || m.room !== req.room || !evs || evs.length > req.limit)
      return s.strike(unentitled('events'))
    const bytes = wireSize(evs)
    if (bytes > this.limits.responseBytes + 4096) return s.strike(volume('events'))
    req.answered = true
    if (!req.state) link.pulled += evs.length
    const more = m.more === true
    const denied = m.denied === true && evs.length === 0
    if (denied) link.held = true
    this.queue(link, bytes, async () => {
      try {
        if (req.state) await this.stateRate(link, evs.length)
        const added = await this.ingest(link, evs, 'sync')
        if (req.filtered && !denied && !added) {
          // A stale advertised head or Bloom false positive may have cut the walk short.
          // Retry with the exact list before declaring any requested event unavailable.
          link.exactHave = true
          if (!req.state) link.pulled -= evs.length
        } else if (!denied && (evs.length === 0 || (!more && added === 0))) {
          for (const id of req.from) link.unavailable.add(id)
        }
      } finally {
        link.requests.delete(rid as number)
        this.land(link, req.from)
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
              this.retryLater(link, prevsOf(result.rec.wire))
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
            if (v.id) link.later.add(v.id)
            continue
          }
          // An event of a newer version is dropped like a refused one, at no cost to the sender.
          if (!v.newer) link.session.strike(v.unentitled ? unentitled('event') : malformed('event'))
          if (v.id) {
            refused.push(v.id)
            link.unavailable.add(v.id)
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
            link.later.add(v.id)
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
          link.unavailable.add(v.id)
        } else if (res.status === 'rejected') {
          refused.push(v.id)
          link.unavailable.add(v.id)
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
            this.retryLater(link, prevsOf(v.wire))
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

  private serve(link: Link, rid: unknown, fn: () => Promise<Walked>) {
    if (!isRid(rid)) return link.session.strike(malformed('rid'))
    if (link.serving >= this.limits.requests) return link.session.strike(volume('requests'))
    link.serving += 1
    this.queue(link, 256, async () => {
      try {
        const { events: found, more, denied } = await fn()
        // A record that didn't open here has no event to send: a peer asks someone else.
        const now = this.deps.clock.now()
        const events = found.filter(e => !e.unreadable && !expired(e, now))
        this.send(link, {
          t: this.t('events'),
          rid,
          room: link.room,
          evs: events.map(e => e.wire),
          more,
          ...(denied ? { denied: true } : {}),
        })
        if (events.length) link.session.useful()
      } finally {
        link.serving -= 1
      }
    })
  }

  private onWant(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    const read = readWith(this.frames.want, m, 'want')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('want'))
    const { from, have } = read.v
    const limit = Math.min(read.v.limit, this.limits.wantLimit)
    const state = read.v.state === true
    const hf = read.v.hf === undefined ? null : readHaveFilter(read.v.hf)
    if (read.v.hf !== undefined && !hf) return s.strike(malformed('want'))
    if (hf) {
      const roots = new Set(from)
      const seen = new Set(have)
      for (const id of state ? link.peerState : link.peerHeads)
        if (!roots.has(id) && !seen.has(id) && hf(id)) {
          have.push(id)
          seen.add(id)
        }
    }
    const bytes = this.limits.responseBytes
    this.serve(link, m.rid, () =>
      this.deps.serving
        ? this.deps.serving.walk(link, from, have, limit, bytes, state)
        : walkBack(this.deps.store.db, link.room, from, have, limit, bytes, this.deps.dag().walk)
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
      const bytes = link.inFlight.reduce((n, p) => n + p.bytes, 0)
      const next = link.waiting[0]
      if (next.until !== undefined && next.until <= this.deps.clock.now()) {
        link.waiting.shift()
        continue
      }
      const size = wireSize(next.wire)
      if (
        link.inFlight.length >= this.limits.pushEvents ||
        (link.inFlight.length > 0 && bytes + size > this.limits.pushBytes)
      )
        return
      link.waiting.shift()
      link.inFlight.push({ id: next.id, bytes: size })
      this.send(link, { t: this.t('push'), room: link.room, ev: next.wire })
    }
  }

  private onPush(m: Message, s: Session) {
    const link = this.linkFor(s, m.room)
    if (!link) return
    const bytes = wireSize(m.ev)
    if (
      link.theirPushes + 1 > this.limits.pushQueueEvents ||
      link.theirPushBytes + bytes > this.limits.pushQueueBytes
    ) {
      if (ballotWire(m.ev) && bytes <= this.limits.pushQueueBytes) {
        const id = (this.deps.claimedId ?? claimedId)(m.ev)
        if (id) void this.send(link, { t: this.t('ack'), room: link.room, ids: [], later: [id] })
        return
      }
      return s.strike(volume('push'))
    }
    link.theirPushes += 1
    link.theirPushBytes += bytes
    this.queue(link, bytes, async () => {
      try {
        await this.pushRate(link)
        await this.ingest(link, [m.ev], 'push')
        await this.fillGaps(link)
      } finally {
        link.theirPushes -= 1
        link.theirPushBytes -= bytes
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
    const set = new Set([...ids, ...drop, ...full, ...later])
    link.inFlight = link.inFlight.filter(p => !set.has(p.id))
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
