import type { VoiceStageAction } from '../realtime_types'
import { b64u, randomBytes } from './canonical'
import type { Message } from './frames'
import { ROOM_SID } from './stage_records'
import {
  BATCH,
  MAX_VERSION,
  channelOf,
  readRecords,
  readStatus,
  sessionId,
  signRecord,
  signStatus,
  stageTopic,
  type Body,
  type Channel,
  type HeldRecord,
} from './stage_frames'
import { StageFloor, type ScheduledFloor, type StageSeat, type StageView } from './stage_floor'
import { malformed } from './strike'
import type { Session } from './session'
import type { VoiceDeps, VoiceLimits } from './voice'

export interface StagePolicy {
  enabled(room: string, ch: string): boolean
  moderator(room: string, ch: string, ik: string): boolean
  above(room: string, ch: string, by: string, to: string): boolean
  canAct(room: string, ik: string): boolean
  revision(room: string): object
  heads(room: string, dev: string): Promise<string[]>
  judge(room: string, ch: string, records: HeldRecord[]): Promise<(boolean | null)[]>
}

export type PeerStageAction =
  | VoiceStageAction
  | { action: 'accept' | 'decline'; invite: string }
  | { action: 'topic'; topic: string }
  | { action: 'live'; on: boolean }
  | { action: 'rehearse'; topic: string }
  | { action: 'mute_for' | 'keepout'; username: string; seconds: number }
  | { action: 'allow'; username: string }
  | { action: 'lower'; username?: string }

interface Hooks {
  seat(): Channel | null
  users(at: Channel): string[]
  media(at: Channel): StageSeat[]
  changed(at: Channel): void
  inbound(s: Session): boolean
  outbound(s: Session): boolean
}

const key = (at: Channel) => at.room + '\n' + at.ch
const actorError = () => new Error('The room or your stage permissions changed.')
const modError = () => new Error('Only a room moderator can do that.')
const frameOf = (f: StageFloor, rows: HeldRecord[]) => ({
  t: 'gstage',
  ...f.at,
  recs: rows.map(r => r.signed),
})

// One ephemeral controller per P2P voice runtime. No stage content enters the
// message DAG, the account connection or a different identity's voice runtime.
export class LiveStages {
  private rooms = new Map<string, StageFloor>()
  private n = 0
  private owner: string
  private seatGeneration = 0
  private retries = new Map<
    Session,
    { timer: unknown; queue: { floor: StageFloor; frame: Message }[] }
  >()

  constructor(
    private deps: VoiceDeps,
    private policy: StagePolicy,
    private limits: VoiceLimits,
    private hooks: Hooks
  ) {
    this.owner = deps.me()
  }

  private now() {
    return this.deps.clock.now()
  }
  private next() {
    return (this.n = Math.max(this.n + 1, this.now()))
  }
  reset() {
    this.seatGeneration++
    for (const { timer } of this.retries.values()) this.deps.clock.clear(timer)
    this.retries.clear()
    this.rooms.clear()
    this.owner = this.deps.me()
  }
  forget(room: string) {
    for (const [id, f] of this.rooms) if (f.at.room === room) this.rooms.delete(id)
  }
  private current(f: StageFloor) {
    return (
      this.deps.me() === this.owner &&
      this.rooms.get(key(f.at)) === f &&
      this.policy.enabled(f.at.room, f.at.ch)
    )
  }
  private floor(at: Channel) {
    if (this.deps.me() !== this.owner) this.reset()
    if (!this.policy.enabled(at.room, at.ch)) return null
    let f = this.rooms.get(key(at))
    if (!f) {
      f = new StageFloor({ room: at.room, ch: at.ch })
      this.rooms.set(key(at), f)
    }
    return f
  }
  private seated(at: Channel) {
    const seat = this.hooks.seat()
    return !!seat && seat.room === at.room && seat.ch === at.ch
  }
  private facts(f: StageFloor) {
    const { room, ch } = f.at
    const me = this.owner
    return {
      me,
      now: this.now(),
      ttl: this.limits.ttlMs,
      skew: this.limits.skewMs,
      seats: this.hooks.users(f.at),
      media: () => this.hooks.media(f.at),
      device: (ik: string, dk: string) => this.deps.device(room, ik, dk),
      member: (ik: string) => ik === me || this.deps.member(room, ik),
      moderator: (ik: string) => this.policy.moderator(room, ch, ik),
      above: (ik: string) => this.policy.above(room, ch, me, ik),
    }
  }

  view(room: string, ch: string): StageView | null {
    const f = this.rooms.get(key({ room, ch }))
    return f && this.current(f) ? f.view : null
  }
  views(room: string) {
    const out: Record<string, StageView> = {}
    for (const f of this.rooms.values())
      if (f.at.room === room && f.view && this.current(f)) out[f.at.ch] = f.view
    return out
  }

  private update(f: StageFloor) {
    if (!this.current(f)) return
    const old = f.view?.sid
    const raised = f.hand
    if (!f.refresh(this.facts(f))) return
    this.hooks.changed(f.at)
    if (old !== f.view?.sid || raised !== f.hand) this.announce(f)
  }
  controlsWaiting(s: Session) {
    return this.retries.has(s)
  }
  private async send(f: StageFloor, s: Session, frame: Message) {
    const r = s.remote
    if (!r || s.state !== 'ready' || !this.current(f)) return
    const { room, ch } = f.at
    if (!this.deps.member(room, r.ik) || !this.deps.device(room, r.ik, r.dk)) return
    if (
      !(await this.deps.allowed(room, ch, r.ik)) ||
      !this.current(f) ||
      !this.deps.member(room, r.ik) ||
      s.state !== 'ready' ||
      !this.deps.device(room, r.ik, r.dk)
    )
      return
    if (frame.t === 'gpresent' && this.controlsWaiting(s)) return
    if (!this.hooks.outbound(s)) {
      // Preserve ordered controls across a full link budget. A subsequent
      // digest repairs dropped refreshes or a longer partition.
      if (frame.t === 'gpresent') return
      let waiting = this.retries.get(s)
      if (!waiting) {
        const timer = this.deps.clock.set(() => {
          const batch = this.retries.get(s)
          this.retries.delete(s)
          for (const item of batch?.queue ?? [])
            void this.send(item.floor, s, item.frame).catch(() => {})
        }, 1000)
        this.retries.set(s, (waiting = { timer, queue: [] }))
      }
      if (waiting.queue.length < 96) waiting.queue.push({ floor: f, frame })
      return
    }
    await s.send(frame)
  }
  private emit(f: StageFloor, frame: Message, from?: Session) {
    for (const s of from ? this.deps.links(f.at.room) : this.deps.sessions(f.at.room))
      if (s !== from) void this.send(f, s, frame).catch(() => {})
  }
  private tell(f: StageFloor, s: Session) {
    const rows = [...f.rows.values()]
    for (let i = 0; i < rows.length; i += BATCH)
      void this.send(f, s, frameOf(f, rows.slice(i, i + BATCH))).catch(() => {})
    for (const a of f.accepts.values())
      if (f.rows.get(a.inv)?.record.to === a.ik) void this.send(f, s, a).catch(() => {})
  }
  private announce(f: StageFloor, to?: Session) {
    if (!this.current(f) || !this.seated(f.at)) return
    const signer = this.deps.signer()
    if (!signer) return
    const frame = signStatus(
      {
        t: 'gpresent',
        ...f.at,
        ik: this.owner,
        dk: signer.dk,
        sid: f.view?.sid ?? ROOM_SID,
        n: this.next(),
        hand: f.hand,
        dg: f.digest(),
      },
      signer
    )
    if (to) void this.send(f, to, frame).catch(() => {})
    else this.emit(f, frame)
  }

  attach(s: Session) {
    for (const t of ['gstage', 'gpresent', 'gpull', 'gaccept']) s.on(t, m => this.receive(s, m))
    s.onClose(() => {
      const waiting = this.retries.get(s)
      if (waiting) this.deps.clock.clear(waiting.timer)
      this.retries.delete(s)
    })
  }

  private async receive(s: Session, m: Message) {
    const r = s.remote
    const owner = this.deps.me()
    if (!r || !this.hooks.inbound(s)) return
    const at = channelOf(m)
    const { room, ch } = at
    if (
      !this.deps.member(room, r.ik) ||
      !this.deps.device(room, r.ik, r.dk) ||
      !this.policy.enabled(room, ch) ||
      !(await this.deps.allowed(room, ch, r.ik)) ||
      !(await this.deps.allowed(room, ch, owner)) ||
      owner !== this.deps.me() ||
      !this.deps.member(room, r.ik) ||
      !this.deps.device(room, r.ik, r.dk) ||
      s.state !== 'ready'
    )
      return
    const f = this.floor(at)
    if (!f) return
    const facts = this.facts(f)
    if (m.t === 'gstage') {
      const incoming = readRecords(at, m.recs, facts.device).filter(
        x => !f.rows.has(x.record.id) && !f.pending.has(x.record.id) && facts.member(x.record.by)
      )
      if (!incoming.length) return
      const fresh = await this.check(f, incoming, s)
      if (fresh.length) this.emit(f, frameOf(f, fresh), s)
      return
    }
    if (m.t === 'gpull') {
      if (!sessionId(m.sid)) throw malformed('gpull')
      if (this.now() - (f.answered.get(s) ?? -Infinity) < this.limits.refreshMs) return
      f.answered.set(s, this.now())
      this.tell(f, s)
      return
    }
    const frame = readStatus(m, r.ik, at)
    const direct = frame.ik === r.ik && frame.dk === r.dk
    if (
      frame.ik === this.owner ||
      !facts.member(frame.ik) ||
      !facts.device(frame.ik, frame.dk) ||
      !(await this.deps.allowed(room, ch, frame.ik)) ||
      !this.current(f) ||
      s.state !== 'ready'
    )
      return
    if (!f.receive(frame, direct, this.facts(f))) return
    this.update(f)
    if (frame.t === 'gpresent') {
      if (
        direct &&
        frame.dg !== f.digest() &&
        this.now() - (f.pulled.get(s) ?? -Infinity) >= this.limits.refreshMs
      ) {
        f.pulled.set(s, this.now())
        void this.send(f, s, { t: 'gpull', ...at, sid: frame.sid }).catch(() => {})
      }
      if (this.now() - (f.forwarded.get(frame.ik) ?? -Infinity) < this.limits.gapMs) return
      f.forwarded.set(frame.ik, this.now())
    }
    this.emit(f, frame, s)
  }

  private async check(f: StageFloor, rows: HeldRecord[], from?: Session): Promise<HeldRecord[]> {
    const { room, ch } = f.at
    const revision = this.policy.revision(room)
    const verdict = await this.policy.judge(room, ch, rows)
    if (!this.current(f) || (from && from.state !== 'ready')) return []
    if (revision !== this.policy.revision(room)) return this.check(f, rows, from)
    const fresh = f.merge(rows, verdict, this.facts(f))
    this.update(f)
    return fresh
  }

  async recheck(room: string) {
    for (const [id, f] of this.rooms) {
      if (f.at.room !== room) continue
      if (!this.current(f)) {
        this.rooms.delete(id)
        this.hooks.changed(f.at)
        continue
      }
      const held = [...f.rows.values(), ...f.pending.values()]
      if (held.length) await this.check(f, held)
      else this.update(f)
    }
  }

  // A late join or a new authenticated session gets winners before presence.
  ready(s: Session, at: Channel) {
    const f = this.floor(at)
    if (!f) return
    this.tell(f, s)
    this.announce(f, s)
  }
  refresh(at: Channel) {
    const f = this.floor(at)
    if (f) this.announce(f)
  }
  roster(at: Channel) {
    const f = this.rooms.get(key(at))
    if (f) this.update(f)
  }
  event(at: Channel, event: ScheduledFloor | null) {
    const f = this.floor(at)
    if (!f) return
    if (f.event && f.event.sid !== event?.sid) {
      // Scheduled lifetimes come exclusively from the signed room event.
      for (const [id, row] of f.rows) if (row.record.sid === f.event.sid) f.rows.delete(id)
      for (const k of f.floors.keys()) if (k.startsWith(f.event.sid + '|')) f.floors.delete(k)
    }
    f.event = event
    this.update(f)
  }
  joined(at: Channel) {
    this.seatGeneration++
    const f = this.floor(at)
    if (!f) return
    this.update(f)
    for (const s of this.deps.sessions(at.room)) this.ready(s, at)
  }
  left(at: Channel) {
    this.seatGeneration++
    const f = this.rooms.get(key(at))
    if (!f) return
    const v = f.view
    const signer = this.deps.signer()
    if (signer && v?.sid && (v.invited || v.speakers.includes(this.owner)) && this.current(f)) {
      // An explicit leave releases the seat. A transport reconnect leaves
      // voice joined and does not perform this operation.
      const by = this.owner
      const sid = v.sid
      const generation = this.seatGeneration
      void this.policy
        .heads(at.room, signer.dk)
        .then(ap => {
          if (
            !this.current(f) ||
            !ap.length ||
            f.view?.sid !== sid ||
            this.deps.signer()?.dk !== signer.dk ||
            (generation !== this.seatGeneration && this.seated(at))
          )
            return
          const step = {
            kind: 'down' as const,
            by,
            to: by,
            sid,
            ap,
            n: this.next(),
            at: this.now(),
          }
          const row = signRecord(at, { ...step, v: f.next(step) }, signer)
          if (f.merge([row], [true], this.facts(f)).length) {
            this.emit(f, frameOf(f, [row]))
            this.update(f)
          }
        })
        .catch(() => {})
    }
    f.hand = false
    this.update(f)
  }
  tick() {
    if (this.owner !== this.deps.me()) return this.reset()
    for (const [id, f] of this.rooms) {
      if (!this.current(f)) {
        this.rooms.delete(id)
        continue
      }
      for (const [rid, x] of f.pending)
        if (this.now() - (x.record.arrival ?? 0) > this.limits.ttlMs + this.limits.skewMs)
          f.pending.delete(rid)
      const pending = [...f.pending.values()].filter(
        x => x.record.at <= this.now() + this.limits.skewMs
      )
      if (pending.length) void this.check(f, pending).catch(() => {})
      this.update(f)
      const v = f.view
      const occupied = v && this.facts(f).seats.some(ik => v.speakers.includes(ik))
      if (!v?.sid || v.scheduled || occupied) f.noSpeakerSince = null
      else if (v.moderator && this.seated(f.at)) {
        f.noSpeakerSince ??= this.now()
        if (this.now() - f.noSpeakerSince >= 600_000)
          void this.act(f.at, this.owner, v.sid, { action: 'end' }).catch(() => {})
      }
    }
  }

  async act(at: Channel, owner: string, expected: string | null, action: PeerStageAction) {
    const f = this.floor(at)
    const { room, ch } = at
    const signer = this.deps.signer()
    const generation = this.seatGeneration
    const valid = () =>
      f &&
      generation === this.seatGeneration &&
      owner === this.owner &&
      this.current(f) &&
      this.seated(at) &&
      this.deps.signer()?.dk === signer?.dk &&
      this.policy.canAct(room, owner) &&
      (f.view?.sid ?? null) === expected
    if (!f || !signer || !valid() || !(await this.deps.allowed(room, ch, owner)) || !valid())
      throw actorError()
    this.update(f)
    const ap = await this.policy.heads(room, signer.dk)
    if (!valid() || !ap.length) throw actorError()
    const v = f.view!
    const sid = v.sid
    const mod = this.policy.moderator(room, ch, owner)
    if (action.action === 'raise_hand' || action.action === 'lower_hand') {
      if (action.action === 'raise_hand' && v.lowered.includes(owner))
        throw new Error('You can raise your hand again in a few minutes.')
      if (v.invited) throw new Error('Answer your invitation first.')
      if (
        !sid ||
        v.speakers.includes(owner) ||
        (action.action === 'raise_hand' && v.status !== 'live')
      )
        throw actorError()
      f.hand = action.action === 'raise_hand'
      this.update(f)
      this.announce(f)
      return
    }
    if (action.action === 'accept') {
      if (!sid || v.invited !== action.invite || v.status !== 'live') throw actorError()
      if (v.speakers.length >= 25) throw new Error('There are already 25 speakers.')
      const frame = signStatus(
        {
          t: 'gaccept',
          room,
          ch,
          sid,
          ik: owner,
          dk: signer.dk,
          n: this.next(),
          inv: action.invite,
        },
        signer
      )
      f.receive(frame, true, this.facts(f))
      f.hand = false
      this.update(f)
      this.emit(f, frame)
      this.announce(f)
      return
    }
    const selfDown =
      action.action === 'decline' || (action.action === 'move_down' && action.username === owner)
    if (!selfDown && !mod) throw modError()
    const target = 'username' in action ? action.username : undefined
    if (
      target &&
      action.action !== 'allow' &&
      !(action.action === 'mute' && !action.muted) &&
      !this.facts(f).seats.includes(target)
    )
      throw actorError()
    if (target && action.action !== 'lower' && !this.policy.above(room, ch, owner, target))
      throw modError()
    const rows: HeldRecord[] = []
    const add = (kind: Body['kind'], session: string, extra: Partial<Body> = {}) => {
      const rec = { sid: session, by: owner, ap, kind, n: this.next(), at: this.now(), ...extra }
      const v = kind === 'start' || kind === 'end' ? 0 : f.next(rec)
      if (v > MAX_VERSION) throw actorError()
      rows.push(signRecord(at, { ...rec, v }, signer))
    }
    switch (action.action) {
      case 'start':
      case 'rehearse': {
        const topic = action.topic.trim().normalize('NFC')
        if (sid || !stageTopic(topic))
          throw new Error('Enter a topic of 1 to 120 characters for a new stage.')
        const next = b64u(randomBytes(16))
        add('start', next, { topic, on: action.action === 'start' })
        add('up', next, { to: owner })
        break
      }
      case 'mute':
        add(action.muted ? 'mute' : 'unmute', ROOM_SID, { to: action.username })
        break
      case 'mute_for':
      case 'keepout': {
        if (![300, 900, 3600, 86400].includes(action.seconds)) throw actorError()
        add(action.action === 'mute_for' ? 'mute' : 'keepout', ROOM_SID, {
          to: action.username,
          until: this.now() + action.seconds * 1000,
        })
        break
      }
      case 'allow':
        add('allow', ROOM_SID, { to: action.username })
        break
      default: {
        if (!sid) throw actorError()
        switch (action.action) {
          case 'topic': {
            const topic = action.topic.trim().normalize('NFC')
            if (!stageTopic(topic)) throw new Error('Enter a topic of 1 to 120 characters.')
            add('topic', sid, { topic })
            break
          }
          case 'end':
            if (v.scheduled) throw new Error('End this stage from the scheduled event.')
            add('end', sid)
            break
          case 'live':
            add('on', sid, { on: action.on })
            break
          case 'decline':
            if (v.invited !== action.invite) throw actorError()
            add('down', sid, { to: owner })
            break
          case 'lower':
            for (const to of v.hands)
              if (!action.username || action.username === to) add('lower', sid, { to })
            if (!rows.length) throw actorError()
            break
          case 'move_down':
            add('down', sid, { to: action.username })
            break
          case 'invite':
          case 'move_up':
            if (v.speakers.length >= 25) throw new Error('There are already 25 speakers.')
            if (action.action === 'invite' && v.older.includes(action.username)) throw actorError()
            add(action.action === 'invite' ? 'invite' : 'up', sid, { to: action.username })
            break
          case 'spotlight':
            if (
              action.users.length > 4 ||
              action.users.some(u => !v.speakers.includes(u.split(':')[0]))
            )
              throw actorError()
            add('spot', sid, { keys: action.users })
            break
          default:
            throw actorError()
        }
      }
    }
    const revision = this.policy.revision(room)
    const judged = await this.policy.judge(room, ch, rows)
    if (
      !valid() ||
      this.policy.revision(room) !== revision ||
      judged.length !== rows.length ||
      !judged.every(x => x === true)
    )
      throw actorError()
    if (f.merge(rows, judged, this.facts(f)).length !== rows.length) throw actorError()
    for (let i = 0; i < rows.length; i += BATCH) this.emit(f, frameOf(f, rows.slice(i, i + BATCH)))
    this.update(f)
  }
}
