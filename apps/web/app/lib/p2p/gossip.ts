import { isKeyId, signTagged, verifyTagged } from './keys'
import { bytesOf } from './canonical'
import { answer, core, type GossipOverlayCore } from './core_load'
import { readCaps, type Message } from './frames'
import { LOCAL, type Local } from './limits'
import type { Clock, Session } from './session'
import type { Link } from './sync'
import { isShortId } from './state'
import { isEventId } from './content'
import {
  HOPS_MAX,
  Presence,
  PRESENCE_MAX,
  PRESENCE_TAG,
  presenceBody,
  type Entry,
  type Proof,
  type Signed,
} from './presence'
import { badSignature, malformed, readWith } from './strike'
import { arr, bool, guarded, obj, str } from '../schema'

// Which members a P2P server room syncs with. Nobody
// connects to everyone: each member links a room with at most `perRoom` sessions (a hard cap,
// dials in flight and members being let in included), asks for `outTarget` of them itself (the
// rest are others asking it), and events spread hop by hop. Candidates are drawn at random,
// weighted towards members we share more rooms with, who can moderate, or we already have a
// session with, and drawn again every `resampleMs`: load spreads over the room instead of
// everyone dialing the owner, and the overlay keeps mixing.
//
// A link for a room is agreed per session: `grlink {rooms}` asks, `grlink_ok {rooms, busy}`
// answers (a room past its budget is busy), `grlink_drop {rooms}` ends it. A session left
// without links (answered busy, or dropped) is handed back (`idle`) to be closed. Presence and
// typing travel one hop, only between joined members over links of that room, so they never
// reach anyone outside it (not even someone only invited), and the presence list names only
// members linked in that room (never who else we have sessions with). A member who appears
// offline in a room says so (`ghide`) to the joined members they have a session with; those show
// them offline there and leave them out of their presence lists, unless the room shows everyone
// connected. Typing is relayed only when it changes, at most once per `typingRelayMs` per typer,
// within a per-link budget.

// What this version adds to link frames' `caps`: 'pd', presence by gossip (presence.ts); 'ps',
// presence claims signed by the member they are about (`gps` frames).
export const GOSSIP_CAPS = ['pd', 'ps']
// Newcomers heard by gossip are passed on after this long.
const RELAY_MS = 1000

const typingFrame = obj({
  room: str(),
  ch: guarded(isShortId, 'a channel id'),
  on: bool,
  ik: guarded(isKeyId, 'a key id').optional(),
})
const threadTypingFrame = typingFrame.extend({ root: guarded(isEventId, 'an event id') })

const isEntry = (e: unknown): e is Entry =>
  Array.isArray(e) &&
  e.length >= 3 &&
  isKeyId(e[0]) &&
  typeof e[1] === 'number' &&
  Number.isFinite(e[1]) &&
  e[1] >= 0 &&
  Number.isInteger(e[2]) &&
  e[2] >= 0 &&
  e[2] <= HOPS_MAX + 1

const isSigned = (e: unknown): e is Signed => {
  if (!Array.isArray(e) || !isEntry(e.slice(0, 3))) return false
  const [, , , n, dk, sig] = e as unknown[]
  return Number.isSafeInteger(n) && (n as number) >= 0 && isKeyId(dk) && bytesOf(sig, 64) !== null
}

const signedPresenceFrame = obj({
  room: str(),
  on: arr(guarded(isSigned, 'a signed presence entry'), { max: PRESENCE_MAX }).map(on =>
    on.map((e): Signed => [e[0], e[1], e[2], e[3], e[4], e[5]])
  ),
})

const presenceGossipFrame = obj({
  room: str(),
  on: arr(guarded(isEntry, 'a presence entry'), { max: PRESENCE_MAX }).map(on =>
    on.map((e): Entry => [e[0], e[1], e[2]])
  ),
})

export const GOSSIP = {
  presenceMax: 64,
  linkRooms: 32,
  // Rooms one `ghide` may name.
  hideRooms: 256,
}

// With limits.ts `gossip`.
export type GossipLimits = typeof GOSSIP & Local['gossip']

// How a room may be linked with a member: everything, its state only (an invited member who
// hasn't joined), or not at all.
export type LinkKind = 'full' | 'state' | false

export interface Candidate {
  ik: string
  shared: number
  moderator: boolean
  live: boolean
  // How long we have seen them up: their longest session with us, or the one open now (ms).
  up?: number
}

// Every hour of uptime seen raises a member's weight by one, up to this.
export const UP_WEIGHT_MAX = 4
const UPS_KEPT = 4096

// FNV-1a over a string, as a number in [0, 1): a stable shuffle within one sampling period.
export const salted = (salt: string, ik: string) => core().salted(salt, ik)

// A weighted random order (Efraimidis-Spirakis): each member draws salted^(1/weight), highest
// first. Shared rooms, moderation, a live session and uptime raise the weight (members who stay
// up make the links that last); nobody is always first. The P2P module ranks them.
export const weightOf = (c: Candidate) => core().weightOf(JSON.stringify(c))

export const rankCandidates = (list: Candidate[], salt: string) =>
  answer<number[]>(core().rankCandidates(JSON.stringify(list), salt)).map(at => list[at])

export interface GossipDeps {
  clock: Clock
  random: () => number
  me: () => string
  // Server rooms we take part in.
  rooms: () => string[]
  // Members of a room other than us that links can be made with (joined).
  members: (room: string) => string[]
  may: (room: string, ik: string) => LinkKind
  shared: (ik: string) => number
  moderator: (room: string, ik: string) => boolean
  sessions: (ik: string) => Session[]
  // The device this node signs its presence claims with (none: it sends none), and whether the
  // room lists `dk` as a device of `ik`. With `device` set, a claim about someone else counts
  // only with that member's own signature.
  signer?: () => { dk: string; sk: Uint8Array } | null
  device?: (room: string, ik: string, dk: string) => boolean
  certs: (ik: string) => { ik: string; certs: import('./keys').Cert[] } | null
  link: (s: Session, room: string) => Link | null
  unlink: (s: Session, room: string) => void
  links: (room: string) => Link[]
  linksOn: (s: Session) => Link[]
  // A link was refused because the asker isn't (or is no longer) let in.
  refused?: (s: Session, room: string) => void
  // Both we and `ik` are joined: a link made while letting them in follows the budget again.
  settled?: (room: string, ik: string) => boolean
  // Whether a dial to `ik` is in flight (it counts against the room's budget), and whether one
  // may start now (not backing off).
  dialing?: (ik: string) => boolean
  dialable?: (ik: string) => boolean
  // A session left without room links.
  idle?: (s: Session) => void
  // A room that keeps fewer links than the limits give (an old copy after a transfer).
  budget?: (room: string) => Pick<GossipLimits, 'perRoom' | 'outTarget'> | null
  // A member let in at the cap, in place of a link that isn't one (someone away from an old copy),
  // for `preferMs` from when we first let them in or keep them that way.
  needs?: (room: string, ik: string) => boolean
  // After every tick.
  onTick?: () => void
  // Whether `ch` is a live text channel of the room (typing elsewhere is ignored), and whether
  // member `ik` may view it (typing there goes only to those who may).
  channel?: (room: string, ch: string) => boolean
  sees?: (room: string, ch: string, ik: string) => boolean
  onPresence: (room: string) => void
  // Whether we appear offline in the room, and whether the room lets its members do that (one
  // that does not shows everyone connected).
  hides?: (room: string) => boolean
  canHide?: (room: string) => boolean
  typingAllowed?: (room: string, ch: string) => boolean
  onTyping: (room: string, ch: string, ik: string, on: boolean) => void
  limits?: Partial<GossipLimits>
}

const isRoomId = (x: unknown): x is string => typeof x === 'string' && /^[A-Za-z0-9_-]{43}$/.test(x)

const roomIds = (max: number) => arr(guarded(isRoomId, 'a room id'), { max })

// The frames whose list lengths follow this node's limits.
const listFrames = (limits: GossipLimits) => ({
  rooms: obj({ rooms: roomIds(limits.linkRooms) }),
  linked: obj({
    rooms: roomIds(limits.linkRooms),
    busy: roomIds(limits.linkRooms).nullable().optional(),
  }),
  hide: obj({ rooms: roomIds(limits.hideRooms) }),
  presence: obj({
    room: str(),
    on: arr(guarded(isKeyId, 'a key id'), { max: limits.presenceMax }),
  }),
})

export class Gossip {
  readonly limits: GossipLimits
  private readonly frames: ReturnType<typeof listFrames>
  private readonly overlay: GossipOverlayCore
  private seen = new Map<string, Map<string, number>>()
  // The rooms each member we have a session with appears offline in, as they last said.
  private saidHiding = new Map<string, Set<string>>()
  private typers = new Map<string, { until: number; timer: unknown }>()
  private sessions = new WeakMap<Session, number>()
  private nextSession = 0
  private salt: string
  private rankCache = new Map<string, { key: string; members: string[]; list: Candidate[] }>()
  // Sessions and when they came up: one without room links after askMs is handed back.
  private since = new Map<Session, number>()
  // The longest session each identity had with us that ended (the latest UPS_KEPT identities).
  private ups = new Map<string, number>()
  private timers: Set<unknown> | null = new Set()
  private started = false

  constructor(private deps: GossipDeps) {
    this.limits = { ...GOSSIP, ...LOCAL.gossip, ...deps.limits }
    this.frames = listFrames(this.limits)
    this.overlay = new (core().GossipOverlay)(
      JSON.stringify({
        preferMs: this.limits.preferMs,
        preferMax: this.limits.preferMax,
        askMs: this.limits.askMs,
        busyMs: this.limits.busyMs,
        typingMs: this.limits.typingMs,
        typingRelayMs: this.limits.typingRelayMs,
        typingPerSec: this.limits.typingPerSec,
      })
    )
    this.salt = String(deps.random())
  }

  private schedule(ms: number, fn: () => void, repeat = false) {
    const timers = this.timers
    if (!timers) return
    let handle: unknown
    const arm = () => {
      handle = this.deps.clock.set(run, ms)
      timers.add(handle)
    }
    const run = () => {
      if (this.timers !== timers) return
      timers.delete(handle)
      fn()
      // A tick can stop the overlay and start a new one.
      if (repeat && this.timers === timers) arm()
    }
    arm()
  }

  start() {
    if (this.started) return
    this.started = true
    this.timers ??= new Set()
    this.schedule(this.limits.tickMs, () => this.tick(), true)
    this.schedule(this.limits.presenceMs, () => this.sendPresence(), true)
    this.schedule(this.limits.resampleMs, () => this.resample(), true)
  }

  stop() {
    const timers = this.timers
    if (!timers) return
    this.started = false
    this.timers = null
    for (const t of timers) this.deps.clock.clear(t)
    for (const t of this.typers.values()) this.deps.clock.clear(t.timer)
    this.typers.clear()
    for (const t of this.relays.values()) this.deps.clock.clear(t)
    this.relays.clear()
  }

  attach(s: Session) {
    s.on('grlink', m => this.onLink(m, s))
    s.on('grlink_ok', m => this.onLinked(m, s))
    s.on('grlink_drop', m => this.onDrop(m, s))
    s.on('gpresence', m => this.onPresenceMsg(m, s))
    s.on('gpd', m => this.onPresenceGossip(m, s))
    s.on('gps', m => this.onSignedPresence(m, s))
    s.on('ghide', m => this.onHideMsg(m, s))
    s.on('gtyping', m => this.onTypingMsg(m, s))
    s.on('ttyping', m => this.onTypingMsg(m, s))
  }

  // A session is up: ask it for the rooms we want it for.
  ready(s: Session) {
    const ik = s.remote?.ik
    if (!ik) return
    this.since.set(s, this.deps.clock.now())
    s.onClose(() => {
      const t = this.since.get(s)
      if (t !== undefined) {
        const up = Math.max(this.ups.get(ik) ?? 0, this.deps.clock.now() - t)
        this.ups.delete(ik)
        this.ups.set(ik, up)
        if (this.ups.size > UPS_KEPT) this.ups.delete(this.ups.keys().next().value as string)
      }
      this.since.delete(s)
      this.closed(s)
    })
    this.tellHiding(s)
    const want = this.deps.rooms().filter(room => this.wants(room, ik))
    this.ask(s, want)
  }

  prefer(room: string, ik: string) {
    this.overlay.prefer(room, ik, this.deps.clock.now())
    for (const s of this.deps.sessions(ik)) this.ask(s, [room])
  }

  isPreferred(room: string, ik: string) {
    return this.overlay.prefers(room, ik, this.deps.clock.now())
  }

  private keeps(room: string, ik: string) {
    return this.overlay.keeps(room, ik, this.deps.clock.now(), !!this.deps.needs?.(room, ik))
  }

  private preferredOf(room: string) {
    return answer<string[]>(this.overlay.preferred(room, this.deps.clock.now()))
  }

  // Every room sharing a session spends the same per-direction typing credit.
  private allow(s: Session, dir: 'in' | 'out') {
    let id = this.sessions.get(s)
    if (id === undefined) this.sessions.set(s, (id = ++this.nextSession))
    return this.overlay.allow(id, this.deps.clock.now(), dir === 'in')
  }

  private full(room: string, ik: string) {
    return this.deps.may(room, ik) === 'full'
  }

  private linked(room: string, ik: string) {
    return this.deps.links(room).some(l => l.ik === ik)
  }

  private need(room: string, flying = 0) {
    const { perRoom, outTarget } = this.cap(room)
    return this.overlay.need(
      room,
      this.deps.clock.now(),
      perRoom,
      outTarget,
      this.deps.links(room).length,
      flying
    )
  }

  private cap(room: string) {
    return this.deps.budget?.(room) ?? this.limits
  }

  // Whether we would ask `ik` for a link to `room` now.
  private wants(room: string, ik: string) {
    if (!this.deps.may(room, ik) || this.linked(room, ik)) return false
    const now = this.deps.clock.now()
    if (this.overlay.busy(room, ik, now) || this.overlay.requested(room, ik, now)) return false
    return (
      this.isPreferred(room, ik) || (this.need(room) > 0 && this.deps.members(room).includes(ik))
    )
  }

  // Members in preference order (worked out once per tick, sampling period and member list).
  private ranked(room: string) {
    const key = `${this.salt}|${Math.floor(this.deps.clock.now() / this.limits.tickMs)}`
    const members = this.deps.members(room)
    const hit = this.rankCache.get(room)
    if (hit?.key === key && hit.members === members) return hit.list
    const list = this.rank(room)
    this.rankCache.set(room, { key, members, list })
    return list
  }

  // How long we have seen `ik` up: its longest ended session with us, or one open now.
  private upOf(ik: string) {
    const now = this.deps.clock.now()
    let up = this.ups.get(ik) ?? 0
    for (const s of this.deps.sessions(ik)) {
      const t = this.since.get(s)
      if (t !== undefined) up = Math.max(up, now - t)
    }
    return up
  }

  private rank(room: string) {
    const list = this.deps
      .members(room)
      .filter(ik => ik !== this.deps.me())
      .map(ik => ({
        ik,
        shared: this.deps.shared(ik),
        moderator: this.deps.moderator(room, ik),
        live: this.deps.sessions(ik).length > 0,
        up: this.upOf(ik),
      }))
    return rankCandidates(list, this.salt)
  }

  private ask(s: Session, rooms: string[]) {
    const ik = s.remote?.ik
    if (!ik || !rooms.length) return
    const now = this.deps.clock.now()
    for (const room of rooms) this.overlay.ask(room, ik, now)
    for (let i = 0; i < rooms.length; i += this.limits.linkRooms)
      void s
        .send({ t: 'grlink', rooms: rooms.slice(i, i + this.limits.linkRooms), caps: GOSSIP_CAPS })
        .catch(() => {})
  }

  // Members to dial for rooms that need more links, best first. Dials in flight to members of
  // a room count against its budget, so a room never has more than `perRoom` sessions coming.
  targets() {
    const out: { ik: string; certs: import('./keys').Cert[] }[] = []
    const seen = new Set<string>()
    for (const room of this.deps.rooms()) {
      const pref = this.preferredOf(room)
      const members = this.deps.members(room)
      let flying = 0
      if (this.deps.dialing) for (const ik of members) if (this.deps.dialing(ik)) flying += 1
      const need = this.need(room, flying)
      const list = [...pref, ...(need ? this.ranked(room).map(c => c.ik) : [])]
      let n = 0
      let fresh = 0
      for (const ik of list) {
        if (n >= this.limits.dialList) break
        const isPref = pref.includes(ik)
        if (!isPref && fresh >= need) break
        if (seen.has(ik) || this.linked(room, ik) || this.deps.sessions(ik).length) continue
        if (!this.deps.may(room, ik)) continue
        // Answered busy lately: dialing again would only open a session to close.
        if (this.overlay.busy(room, ik, this.deps.clock.now())) continue
        if (this.deps.dialable && !this.deps.dialable(ik)) continue
        const c = this.deps.certs(ik)
        if (!c) continue
        seen.add(ik)
        out.push(c)
        n += 1
        if (!isPref) fresh += 1
      }
    }
    return out
  }

  // Asks live sessions for the rooms that need links, and keeps rooms within their budget.
  tick() {
    const now = this.deps.clock.now()
    this.overlay.prune(now)
    for (const [s, t] of this.since) if (now - t >= this.limits.askMs) this.checkIdle(s)
    for (const room of this.deps.rooms()) {
      for (const l of this.deps.links(room))
        if (!this.deps.may(room, l.ik)) this.drop(l.session, room)
      if (this.deps.settled)
        for (const ik of this.preferredOf(room))
          if (this.deps.settled(room, ik)) this.overlay.settled(room, ik)
      this.trim(room)
      // Members we already have a session with, best first, at most `candidates` a tick.
      let asks = 0
      for (const c of this.ranked(room)) {
        if (asks >= this.limits.candidates) break
        if (!c.live) continue
        if (!this.wants(room, c.ik)) continue
        const s = this.deps.sessions(c.ik)[0]
        if (s) {
          this.ask(s, [room])
          asks += 1
        }
      }
      for (const ik of this.preferredOf(room))
        if (asks < this.limits.candidates && this.wants(room, ik)) {
          const s = this.deps.sessions(ik)[0]
          if (s) {
            this.ask(s, [room])
            asks += 1
          }
        }
    }
    this.deps.onTick?.()
  }

  // Past the budget (members let in on top of it), the links others asked for go first, the
  // least preferred first.
  private trim(room: string) {
    const links = this.deps.links(room)
    const extra = links.length - this.cap(room).perRoom
    if (extra <= 0) return
    for (const link of this.victims(room, links, extra)) this.drop(link.session, room)
  }

  private victims(room: string, links: Link[], count: number) {
    const order = this.ranked(room).map(c => c.ik)
    const choices = links.map(l => [l.ik, this.keeps(room, l.ik)])
    const indices = this.overlay.victims(
      room,
      JSON.stringify(order),
      JSON.stringify(choices),
      count
    )
    return answer<number[]>(indices).map(i => links[i])
  }

  // A new sampling period: links we asked for that the new order doesn't keep are ended, and
  // tick() asks others.
  resample() {
    this.salt = String(this.deps.random())
    for (const room of this.deps.rooms()) {
      const keep = this.ranked(room)
        .slice(0, this.cap(room).outTarget)
        .map(c => c.ik)
      const drop = this.overlay.resample(room, JSON.stringify(keep), this.deps.clock.now())
      for (const ik of answer<string[]>(drop)) {
        for (const l of this.deps.links(room)) if (l.ik === ik) this.drop(l.session, room)
      }
    }
    this.tick()
  }

  private drop(s: Session, room: string) {
    const ik = s.remote?.ik
    if (ik) this.overlay.outgoing(room, ik, false)
    this.deps.unlink(s, room)
    void s.send({ t: 'grlink_drop', rooms: [room] }).catch(() => {})
    this.checkIdle(s)
  }

  private checkIdle(s: Session) {
    if (!this.deps.linksOn(s).length) this.deps.idle?.(s)
  }

  // Room for a preferred (or needed) member at the cap: the least preferred link someone else
  // asked for goes. False when every link is preferred or needed.
  private evictFor(room: string) {
    const [victim] = this.victims(room, this.deps.links(room), 1)
    if (!victim) return false
    this.drop(victim.session, room)
    return true
  }

  // Ends every link of a room (we left it), after a moment, so our last events still go out.
  leave(room: string) {
    this.overlay.leave(room)
    this.schedule(this.limits.leaveMs, () => {
      if (this.deps.rooms().includes(room)) return
      for (const l of this.deps.links(room)) this.drop(l.session, room)
    })
  }

  private closed(s: Session) {
    const ik = s.remote?.ik
    if (!ik) return
    if (!this.deps.sessions(ik).length) this.overlay.close(ik)
    if (!this.deps.sessions(ik).length && this.saidHiding.delete(ik))
      for (const room of this.deps.rooms()) this.deps.onPresence(room)
  }

  private onLink(m: Message, s: Session) {
    const ik = s.remote?.ik
    const read = readWith(this.frames.rooms, m, 'rooms')
    if ('unknown' in read) return
    if (!ik || 'strike' in read || !this.noteCaps(m, s)) return s.strike(malformed('rooms'))
    const { rooms } = read.v
    const ok: string[] = []
    const busy: string[] = []
    for (const room of rooms) {
      if (!this.deps.rooms().includes(room) || !this.deps.may(room, ik)) {
        busy.push(room)
        if (this.deps.rooms().includes(room)) this.deps.refused?.(s, room)
        continue
      }
      const have = this.linked(room, ik)
      const atCap = !have && this.deps.links(room).length >= this.cap(room).perRoom
      if (atCap && !(this.keeps(room, ik) && this.evictFor(room))) busy.push(room)
      else ok.push(room)
    }
    // The answer goes out before our heads, so the other side links first.
    void s.send({ t: 'grlink_ok', rooms: ok, busy, caps: GOSSIP_CAPS }).catch(() => {})
    for (const room of ok) this.deps.link(s, room)
    if (!ok.length) this.checkIdle(s)
  }

  private onLinked(m: Message, s: Session) {
    const ik = s.remote?.ik
    const read = readWith(this.frames.linked, m, 'rooms')
    if ('unknown' in read) return
    if (!ik || 'strike' in read || !this.noteCaps(m, s)) return s.strike(malformed('rooms'))
    const rooms = read.v.rooms
    const busy = read.v.busy ?? []
    const now = this.deps.clock.now()
    for (const room of rooms) {
      const allowed = this.deps.rooms().includes(room) && this.deps.may(room, ik)
      if (allowed) this.overlay.answered(room, ik, now, false)
      const atCap =
        allowed && !this.linked(room, ik) && this.deps.links(room).length >= this.cap(room).perRoom
      if (!allowed || (atCap && !(this.keeps(room, ik) && this.evictFor(room)))) {
        void s.send({ t: 'grlink_drop', rooms: [room] }).catch(() => {})
        continue
      }
      if (this.deps.link(s, room)) this.overlay.outgoing(room, ik, true)
    }
    for (const room of busy) {
      if (this.deps.rooms().includes(room)) this.overlay.answered(room, ik, now, true)
    }
    this.checkIdle(s)
  }

  private onDrop(m: Message, s: Session) {
    const ik = s.remote?.ik
    const read = readWith(this.frames.rooms, m, 'rooms')
    if ('unknown' in read) return
    if (!ik || 'strike' in read) return s.strike(malformed('rooms'))
    for (const room of read.v.rooms) {
      if (this.deps.rooms().includes(room)) this.overlay.outgoing(room, ik, false)
      this.deps.unlink(s, room)
    }
    this.checkIdle(s)
  }

  // ----- Presence -----

  // Sessions whose peer takes presence by gossip ('pd' in the caps of its link frames).
  private pd = new WeakSet<Session>()
  private ps = new WeakSet<Session>()
  private noteCaps(m: Message, s: Session) {
    const caps = readCaps(m.caps)
    if (!caps) return false
    if (caps.includes('pd')) this.pd.add(s)
    if (caps.includes('ps')) this.ps.add(s)
    return true
  }
  private gossiped = new Map<string, Presence>()
  private presenceOf(room: string) {
    let p = this.gossiped.get(room)
    if (!p)
      this.gossiped.set(
        room,
        (p = new Presence(
          this.deps.me(),
          this.limits.presenceTtl,
          PRESENCE_MAX,
          this.limits.presenceMs
        ))
      )
    return p
  }

  private sendPresence() {
    for (const room of this.deps.rooms()) this.sendRoomPresence(room)
    this.prune()
  }

  // Our presence frame of a room on each of its links: by gossip to peers that take it, as the
  // members we link with to the others.
  private sendRoomPresence(room: string, onlyGossip = false) {
    const links = this.deps.links(room).filter(l => this.full(room, l.ik))
    if (!links.length) return
    const now = this.deps.clock.now()
    const members = new Set(this.deps.members(room))
    const shown = (ik: string) => members.has(ik) && !this.hidden(room, ik)
    let on: string[] | null = null
    const signs = links.some(l => this.ps.has(l.session)) && !this.hiding(room)
    const mine = signs ? this.claim(room, now) : null
    for (const l of links) {
      if (this.ps.has(l.session) && this.deps.signer) {
        const frame = this.presenceOf(room).signedFrame(l, now, mine, shown)
        void l.session.send({ t: 'gps', room, on: frame }).catch(() => {})
      } else if (this.pd.has(l.session)) {
        const frame = this.presenceOf(room).frame(l, now, !this.hiding(room), shown)
        void l.session.send({ t: 'gpd', room, on: frame }).catch(() => {})
      } else if (!onlyGossip) {
        on ??= this.linkedMembers(room)
          .filter(ik => !this.hidden(room, ik))
          .slice(0, this.limits.presenceMax)
        void l.session.send({ t: 'gpresence', room, on }).catch(() => {})
      }
    }
  }

  // Newcomers heard by gossip go on within a second.
  private relays = new Map<string, unknown>()
  private relaySoon(room: string) {
    if (!this.timers || this.relays.has(room)) return
    this.relays.set(
      room,
      this.deps.clock.set(() => {
        this.relays.delete(room)
        this.sendRoomPresence(room, true)
      }, RELAY_MS)
    )
  }

  // Our own claim of being online in `room`, signed now.
  private claim(room: string, now: number): Proof | null {
    const key = this.deps.signer?.()
    if (!key) return null
    const sig = signTagged(key.sk, PRESENCE_TAG, presenceBody(room, this.deps.me(), now))
    return { n: now, dk: key.dk, sig }
  }

  // Claims with their members' signatures: one that is news is checked against the devices the
  // room lists for its member, and a signature that does not hold strikes whoever passed it on.
  private onSignedPresence(m: Message, s: Session) {
    const read = readWith(signedPresenceFrame, m, 'presence')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('presence'))
    const { room, on: entries } = read.v
    if (!this.fullLink(s, room)) return
    const members = new Set(this.deps.members(room))
    const held = this.presenceOf(room)
    const seen = { forged: false }
    const fresh = held.takeSigned(entries, this.deps.clock.now(), ([ik, , , n, dk, sig]) => {
      if (!members.has(ik) || this.hidden(room, ik)) return false
      if (this.deps.device && !this.deps.device(room, ik, dk)) return false
      if (verifyTagged(dk, PRESENCE_TAG, presenceBody(room, ik, n), sig)) return true
      seen.forged = true
      return false
    })
    if (seen.forged) s.strike(badSignature('presence'))
    if (fresh) this.relaySoon(room)
    this.deps.onPresence(room)
  }

  private onPresenceGossip(m: Message, s: Session) {
    const read = readWith(presenceGossipFrame, m, 'presence')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('presence'))
    const { room, on: entries } = read.v
    if (!this.fullLink(s, room)) return
    const members = new Set(this.deps.members(room))
    // Without signatures, a peer's word counts for itself only.
    const from = s.remote?.ik
    const own = this.deps.device !== undefined
    const fresh = this.presenceOf(room).take(
      entries,
      this.deps.clock.now(),
      ik =>
        members.has(ik) && !this.hidden(room, ik) && ik !== this.deps.me() && (!own || ik === from)
    )
    if (fresh) this.relaySoon(room)
    this.deps.onPresence(room)
  }

  // Joined members we have a link of this room with: all a presence report may name.
  private linkedMembers(room: string) {
    return [...new Set(this.deps.links(room).map(l => l.ik))].filter(ik => this.full(room, ik))
  }

  // Members of the room we have a session with right now (shown here, never sent).
  private direct(room: string) {
    return this.deps.members(room).filter(ik => this.deps.sessions(ik).length > 0)
  }

  // A link of this room with a joined member, on this session.
  private fullLink(s: Session, room: string) {
    const ik = s.remote?.ik
    return !!ik && this.full(room, ik) && this.deps.linksOn(s).some(l => l.room === room)
  }

  private onPresenceMsg(m: Message, s: Session) {
    const read = readWith(this.frames.presence, m, 'presence')
    if ('unknown' in read) return
    if ('strike' in read) return s.strike(malformed('presence'))
    const { room, on } = read.v
    // Only over a link of that room with a joined member: presence never comes from (or goes
    // to) outside it.
    if (!this.fullLink(s, room)) return
    const members = new Set(this.deps.members(room))
    const now = this.deps.clock.now()
    let seen = this.seen.get(room)
    if (!seen) {
      seen = new Map()
      this.seen.set(room, seen)
    }
    for (const ik of on) if (members.has(ik) && !this.hidden(room, ik)) seen.set(ik, now)
    // What older peers report goes on by gossip too: a claim one hop away.
    const from = s.remote?.ik
    const p = this.presenceOf(room)
    if (from && members.has(from) && !this.hidden(room, from)) p.seen(from, now, 0)
    // Without signatures, a peer's word counts for itself only.
    if (this.deps.device) return this.deps.onPresence(room)
    for (const ik of on) if (members.has(ik) && !this.hidden(room, ik)) p.seen(ik, now, 1)
    this.deps.onPresence(room)
  }

  // The rooms we appear offline in, told to `only` or to every member we have a session with:
  // each hears the rooms they are joined in, and an empty list once we show again.
  tellHiding(only?: Session) {
    const rooms = this.deps.rooms().filter(room => this.hiding(room))
    const sessions = only
      ? [only]
      : [...new Set(this.deps.rooms().flatMap(room => this.deps.members(room)))].flatMap(ik =>
          this.deps.sessions(ik)
        )
    for (const s of new Set(sessions)) {
      const ik = s.remote?.ik
      if (!ik) continue
      const shared = rooms.filter(room => this.full(room, ik)).slice(0, this.limits.hideRooms)
      if (shared.length || !only) void s.send({ t: 'ghide', rooms: shared }).catch(() => {})
    }
  }

  private onHideMsg(m: Message, s: Session) {
    const ik = s.remote?.ik
    const read = readWith(this.frames.hide, m, 'rooms')
    if ('unknown' in read) return
    if (!ik || 'strike' in read) return s.strike(malformed('rooms'))
    const { rooms } = read.v
    const before = this.saidHiding.get(ik) ?? new Set<string>()
    const now = new Set(rooms.filter(room => this.full(room, ik)))
    if (now.size) this.saidHiding.set(ik, now)
    else this.saidHiding.delete(ik)
    for (const room of new Set([...before, ...now]))
      if (before.has(room) !== now.has(room)) {
        if (now.has(room)) this.seen.get(room)?.delete(ik)
        this.deps.onPresence(room)
      }
  }

  // Whether we appear offline in the room.
  hiding(room: string) {
    return this.deps.hides?.(room) === true
  }

  // Whether `ik` appears offline in the room, to us and to those we report presence to.
  private hidden(room: string, ik: string) {
    return this.saidHiding.get(ik)?.has(room) === true && this.deps.canHide?.(room) !== false
  }

  private prune() {
    const now = this.deps.clock.now()
    for (const [room, seen] of this.seen) {
      let changed = false
      for (const [ik, at] of seen)
        if (now - at > this.limits.presenceTtl) {
          seen.delete(ik)
          changed = true
        }
      if (changed) this.deps.onPresence(room)
    }
    for (const [room, p] of this.gossiped)
      if (!this.deps.rooms().includes(room)) this.gossiped.delete(room)
      else if (p.prune(now)) this.deps.onPresence(room)
  }

  // Members online as far as we know: us, members we have a session with, and members a session
  // peer of this room reported in the last minute. Not those who appear offline here, us among
  // them.
  online(room: string): Set<string> {
    const out = new Set<string>(this.hiding(room) ? [] : [this.deps.me()])
    const members = new Set(this.deps.members(room))
    for (const ik of this.direct(room)) if (!this.hidden(room, ik)) out.add(ik)
    const now = this.deps.clock.now()
    for (const [ik, at] of this.seen.get(room) ?? [])
      if (now - at <= this.limits.presenceTtl && members.has(ik) && !this.hidden(room, ik))
        out.add(ik)
    for (const ik of this.gossiped.get(room)?.online(now) ?? [])
      if (members.has(ik) && !this.hidden(room, ik)) out.add(ik)
    return out
  }

  // ----- Typing -----

  // Typing in a channel (`gtyping`), or in one of its threads (`ttyping`, with the root): its own
  // op, so older clients ignore it and older relays don't pass it on as channel typing.
  typing(room: string, ch: string, on: boolean, root?: string) {
    if (this.deps.typingAllowed?.(room, ch) === false) return
    const frame = root ? { t: 'ttyping', room, ch, root, on } : { t: 'gtyping', room, ch, on }
    for (const l of this.deps.links(room))
      if (this.full(room, l.ik) && this.sees(room, ch, l.ik) && this.allow(l.session, 'out'))
        void l.session.send(frame).catch(() => {})
  }

  private onTypingMsg(m: Message, s: Session) {
    const from = s.remote?.ik
    const threadRead = m.t === 'ttyping' ? readWith(threadTypingFrame, m, 'typing') : null
    const read = threadRead ?? readWith(typingFrame, m, 'typing')
    if ('unknown' in read) return
    if (!from || 'strike' in read) return s.strike(malformed('typing'))
    const { room, ch, on } = read.v
    const root = threadRead && 'v' in threadRead ? threadRead.v.root : null
    if (!this.fullLink(s, room) || !this.allow(s, 'in')) return
    if (this.deps.channel && !this.deps.channel(room, ch)) return
    if (this.deps.typingAllowed?.(room, ch) === false) return
    const ik = read.v.ik ?? from
    if (ik === this.deps.me() || !this.deps.members(room).includes(ik)) return
    if (!this.full(room, ik) || !this.sees(room, ch, ik)) return
    const place = placeOf(ch, root)
    const changed = this.typed(room, place, ik, on)
    // One hop: what a peer typed goes on to our other links of the room, and no further; at
    // most once per typingRelayMs per typer (a stop only when it changes something), within
    // each link's budget.
    const key = `${room}\n${place}\n${ik}`
    if (!this.overlay.relay(key, this.deps.clock.now(), on, changed, read.v.ik === undefined))
      return
    const frame = root
      ? { t: 'ttyping', room, ch, root, on, ik }
      : { t: 'gtyping', room, ch, on, ik }
    for (const l of this.deps.links(room))
      if (
        l.session !== s &&
        l.ik !== ik &&
        this.full(room, l.ik) &&
        this.sees(room, ch, l.ik) &&
        this.allow(l.session, 'out')
      )
        void l.session.send(frame).catch(() => {})
  }

  private sees(room: string, ch: string, ik: string) {
    return this.deps.sees?.(room, ch, ik) ?? true
  }

  // Shows or stops showing a typer in a place (a channel, or `{channel}#{root}`); true when that
  // changed.
  private typed(room: string, place: string, ik: string, on: boolean) {
    if (!this.timers) return false
    const key = `${room}\n${place}\n${ik}`
    const cur = this.typers.get(key)
    if (cur) this.deps.clock.clear(cur.timer)
    if (!on) {
      if (cur) {
        this.typers.delete(key)
        this.deps.onTyping(room, place, ik, false)
      }
      return !!cur
    }
    const ttl = this.limits.typingMs
    this.typers.set(key, {
      until: this.deps.clock.now() + ttl,
      timer: this.deps.clock.set(() => this.typed(room, place, ik, false), ttl),
    })
    if (!cur) this.deps.onTyping(room, place, ik, true)
    return !cur
  }

  // Stops showing someone typing (their message arrived).
  stopTyping(room: string, ch: string, ik: string, root: string | null = null) {
    this.typed(room, placeOf(ch, root), ik, false)
  }

  clearClosedTyping(room?: string) {
    for (const key of this.typers.keys()) {
      const [r, place, ik] = key.split('\n')
      if (room !== undefined && r !== room) continue
      if (this.deps.typingAllowed?.(r, place.split('#')[0]) === false) {
        this.typed(r, place, ik, false)
        this.overlay.clear(key)
      }
    }
  }

  typingIn(room: string, ch: string, root: string | null = null) {
    const prefix = `${room}\n${placeOf(ch, root)}\n`
    return [...this.typers.keys()].filter(k => k.startsWith(prefix)).map(k => k.split('\n')[2])
  }
}

const placeOf = (ch: string, root: string | null) => (root ? `${ch}#${root}` : ch)
