import { sha256 } from '../crypto/hash'
import { b64u, utf8 } from './canonical'
import {
  entryOf,
  keepPending,
  livePresence,
  pruneStage,
  reduceP2p,
  ROOM_SID,
  type P2pCtx,
  type P2pStage,
  type StageRecord,
} from './stage_records'
import type { HeldRecord, SignedStatus, Channel } from './stage_frames'
import { HAND_COOLDOWN_SECS } from '../room_stage'

export type ScheduledFloor = { sid: string; by: string; topic: string; at: number }
export interface StageView extends P2pStage {
  hands: string[]
  invited: string | null
  moderator: boolean
  manageable: string[]
  scheduled: boolean
  older: string[]
  lowered: string[]
  invitations: string[]
  muteUntil: Record<string, number>
  meshFull?: boolean
  meshOmit?: string[]
}

export interface StageSeat {
  ik: string
  joined: number
  video: boolean
  host?: string
}

// Speakers reserve mesh links for other speakers. The audience budget is
// separate, and listeners reachable over the same SFU do not spend it.
export function stageMesh(me: string, stage: P2pStage, seats: StageSeat[]) {
  const up = new Set(stage.speakers)
  const here = seats.filter(p => !stage.keptOut.includes(p.ik))
  const audience = here.filter(p => !up.has(p.ik))
  if (audience.length <= 8) return {}
  audience.sort((a, b) => a.joined - b.joined || (a.ik < b.ik ? -1 : 1))
  const meshOmit: string[] = []
  for (const speaker of here) {
    if (!up.has(speaker.ik) || (up.has(me) && speaker.ik !== me)) continue
    const limit = speaker.video ? 8 : 40
    const excess = audience.filter(p => !speaker.host || p.host !== speaker.host).slice(limit)
    if (speaker.ik === me) meshOmit.push(...excess.map(p => p.ik))
    else if (excess.some(p => p.ik === me)) return { meshFull: true }
  }
  return meshOmit.length ? { meshOmit } : {}
}

type Here = Extract<SignedStatus, { t: 'gpresent' }> & {
  arrival: number
  direct: boolean
  raised: number
}

export interface FloorFacts {
  me: string
  now: number
  ttl: number
  skew: number
  device: (ik: string, dk: string) => boolean
  moderator: (ik: string) => boolean
  member: (ik: string) => boolean
  seats: string[]
  media: () => StageSeat[]
  above: (ik: string) => boolean
}

const MAX_RECORDS = 512
const entryKey = (r: StageRecord) => r.sid + '|' + entryOf(r)

// Each channel holds only authenticated operations. The signed wrappers travel
// on the wire, while arrival time, high-water marks and floors stay local.
export class StageFloor {
  readonly rows = new Map<string, HeldRecord>()
  readonly pending = new Map<string, HeldRecord>()
  readonly present = new Map<string, Here>()
  readonly accepts = new Map<string, Extract<SignedStatus, { t: 'gaccept' }>>()
  readonly floors = new Map<string, number>()
  readonly pulled = new WeakMap<object, number>()
  readonly answered = new WeakMap<object, number>()
  readonly forwarded = new Map<string, number>()
  event: ScheduledFloor | null = null
  emptySince: number | null = null
  noSpeakerSince: number | null = null
  view: StageView | null = null
  hand = false
  constructor(readonly at: Channel) {}

  next(rec: Pick<StageRecord, 'sid' | 'kind' | 'to'>) {
    const entry = entryKey(rec as StageRecord)
    let highest = this.floors.get(entry) ?? 0
    for (const { record } of this.rows.values())
      if (entryKey(record) === entry) highest = Math.max(highest, record.v)
    return highest + 1
  }

  // Missing ACL parents and clocks beyond our skew wait within a bounded set.
  merge(batch: HeldRecord[], verdict: (boolean | null)[], f: FloorFacts) {
    const fresh: HeldRecord[] = []
    let roomCount = 0
    for (const { record } of this.rows.values()) if (record.sid === ROOM_SID) roomCount++
    for (const [i, row] of batch.entries()) {
      const r = row.record
      const known = this.rows.has(r.id)
      this.pending.delete(r.id)
      if (
        !f.device(r.by, row.signed.dk) ||
        !f.member(r.by) ||
        verdict[i] === false ||
        verdict[i] === undefined
      ) {
        this.rows.delete(r.id)
        continue
      }
      // A self-signed step-down can arrive before the stage. Keep it in
      // the bounded waiting set until a moderator's record anchors it.
      const orphan =
        r.kind === 'down' &&
        r.to === r.by &&
        this.event?.sid !== r.sid &&
        !known &&
        ![...this.rows.values()].some(x => x.record.sid === r.sid && x.record.kind !== 'down')
      if (verdict[i] === null || r.at > f.now + f.skew || orphan) {
        if (!known && this.pending.size < MAX_RECORDS) {
          r.arrival ??= f.now
          this.pending.set(r.id, row)
        }
        continue
      }
      if (known || r.v < (this.floors.get(entryKey(r)) ?? 0)) continue
      // Limit each scope independently. At capacity a correction can still
      // replace its own older entry, and an end can still close that session.
      const count = r.sid === ROOM_SID ? roomCount : this.rows.size - roomCount
      if (count >= MAX_RECORDS) {
        const replaces = [...this.rows.values()].find(
          ({ record: old }) =>
            r.sid === old.sid &&
            (r.kind === 'end' ? old.kind !== 'end' : old.v < r.v && entryOf(r) === entryOf(old))
        )
        if (!replaces) continue
        this.rows.delete(replaces.record.id)
        if (r.sid === ROOM_SID) roomCount--
      }
      this.rows.set(r.id, row)
      if (r.sid === ROOM_SID) roomCount++
      fresh.push(row)
    }
    const pending = new Set(
      keepPending(
        [...this.pending.values()].map(x => x.record),
        f.now,
        f.ttl,
        f.skew
      ).map(r => r.id)
    )
    for (const id of this.pending.keys()) if (!pending.has(id)) this.pending.delete(id)
    return fresh
  }

  receive(frame: SignedStatus, direct: boolean, f: FloorFacts) {
    if (frame.t === 'gaccept') {
      const key = frame.inv + '|' + frame.ik
      // A reordered acceptance is recovered with the next digest and pull.
      const invite = this.rows.get(frame.inv)?.record
      if (
        !invite ||
        invite.kind !== 'invite' ||
        invite.sid !== frame.sid ||
        invite.to !== frame.ik ||
        this.accepts.has(key) ||
        this.accepts.size >= MAX_RECORDS
      )
        return false
      this.accepts.set(key, frame)
      return true
    }
    const old = this.present.get(frame.ik)
    if (
      (old && old.n >= frame.n) ||
      (!direct && (frame.n > f.now + f.skew || frame.n < f.now - f.ttl - 30_000))
    )
      return false
    if (!old && this.present.size >= MAX_RECORDS) return false
    const raised = old?.hand && old.sid === frame.sid ? old.raised : f.now
    this.present.set(frame.ik, { ...frame, arrival: f.now, direct, raised })
    return true
  }

  digest() {
    const list = [...this.rows.values()].map(
      ({ record: r }) => `${r.sid}|${entryOf(r) ?? r.kind}|${r.v}|${r.id}`
    )
    for (const a of this.accepts.values())
      if (this.rows.get(a.inv)?.record.to === a.ik) list.push(`${a.sid}|accept|${a.inv}|${a.ik}`)
    return b64u(sha256(utf8(list.sort().join('\n'))).slice(0, 8))
  }

  refresh(f: FloorFacts) {
    const seats = new Set(f.seats)
    if (seats.size) this.emptySince = null
    else this.emptySince ??= f.now
    for (const [ik, p] of this.present) {
      if (p.arrival + f.ttl + f.skew < f.now || !f.device(ik, p.dk) || !f.member(ik)) {
        this.present.delete(ik)
        this.forwarded.delete(ik)
      }
    }
    for (const [key, a] of this.accepts)
      if (!f.device(a.ik, a.dk) || !f.member(a.ik)) this.accepts.delete(key)
    const frames = [...this.present.values()].filter(p => seats.has(p.ik))
    const here = (sid: string) => {
      const people = livePresence(frames, sid, f.now, f.ttl, 30_000)
      if (seats.has(f.me) && !people.includes(f.me)) people.push(f.me)
      return people
    }
    const accepted = [...this.accepts.values()].map(a => ({ sid: a.sid, inv: a.inv, from: a.ik }))
    const confirmed = new Set<string>()
    const valid: StageRecord[] = []
    const invites: StageRecord[] = []
    const ended = new Set<string>()
    for (const [id, { record: r, signed }] of this.rows) {
      const expired =
        this.emptySince !== null &&
        f.now - this.emptySince >= 300_000 &&
        r.kind === 'mute' &&
        !r.until
      if (!f.device(r.by, signed.dk) || !f.member(r.by) || expired) {
        if (expired)
          this.floors.set(entryKey(r), Math.max(this.floors.get(entryKey(r)) ?? 0, r.v + 1))
        this.rows.delete(id)
        continue
      }
      if (r.kind === 'end') ended.add(r.sid)
      confirmed.add(id)
      if (r.kind === 'invite' && this.accepts.get(id + '|' + r.to)?.sid !== r.sid) invites.push(r)
      else valid.push(r)
    }
    // The host has already verified each record, including C(ap), its rank
    // and concurrent denies. Never substitute the moderator's current rank.
    const ctx: P2pCtx = {
      now: f.now,
      skewMs: f.skew,
      memberNow: f.member,
      deviceLive: r => confirmed.has(r.id),
      positionHeld: () => true,
      moderatorAt: () => true,
      canActAt: () => true,
      moderatorNow: f.moderator,
      presentIn: here,
    }
    const { kept, floors } = pruneStage(valid, ctx)
    for (const [k, v] of floors) this.floors.set(k, Math.max(this.floors.get(k) ?? 0, v))
    const retained = new Set(kept.map(r => r.id))
    for (const r of invites) if (r.v >= (this.floors.get(entryKey(r)) ?? 0)) retained.add(r.id)
    for (const [id, { record: r }] of this.rows)
      if (!retained.has(id) || (ended.has(r.sid) && r.kind !== 'end')) this.rows.delete(id)
    for (const [key, a] of this.accepts) if (!this.rows.has(a.inv)) this.accepts.delete(key)
    for (const k of this.floors.keys()) if (ended.has(k.split('|')[0])) this.floors.delete(k)
    // A signed step-down from an ordinary listener cannot open a new stage.
    const sessions = new Set(kept.filter(r => r.kind !== 'down' || r.by !== r.to).map(r => r.sid))
    const active = kept.filter(
      r =>
        r.sid === ROOM_SID ||
        (this.event ? r.sid === this.event.sid : r.sid.length === 22 && sessions.has(r.sid))
    )
    if (this.event) {
      const { sid, by, topic, at } = this.event
      // The signed room event has already passed the same historical ACL
      // check. It anchors the session even before its first control arrives.
      const base = { sid, by, at, ap: [], n: 0, v: 0 }
      active.push(
        { ...base, id: sid, kind: 'start', on: true, topic },
        { ...base, id: sid + '-up', kind: 'up', to: by }
      )
      confirmed.add(sid)
      confirmed.add(sid + '-up')
    }
    const stage = reduceP2p(active, accepted, ctx, this.floors)
    const muteUntil: Record<string, number> = {}
    for (const m of active
      .filter(r => r.kind === 'mute')
      .sort(
        (a, b) =>
          a.v - b.v ||
          a.at - b.at ||
          (a.by !== b.by ? (a.by > b.by ? 1 : -1) : a.n - b.n || (a.id > b.id ? 1 : -1))
      )) {
      if (m.to && stage.muted.includes(m.to)) muteUntil[m.to] = m.until ?? 0
    }
    const lowered = [
      ...new Set(
        active
          .filter(
            r =>
              r.sid === stage.sid && r.kind === 'lower' && r.at + HAND_COOLDOWN_SECS * 1000 > f.now
          )
          .map(r => r.to!)
      ),
    ]
    const awaiting = invites.filter(r => r.sid === stage.sid && this.rows.has(r.id))
    const invitations = [...new Set(awaiting.map(r => r.to!))]
    const handAllowed = (ik: string) =>
      !stage.speakers.includes(ik) && !lowered.includes(ik) && !invitations.includes(ik)
    if (stage.sid !== this.view?.sid || !handAllowed(f.me)) this.hand = false
    const hereNow = new Set(stage.sid ? here(stage.sid) : [])
    const hands = frames
      .filter(p => p.sid === stage.sid && p.hand && hereNow.has(p.ik) && handAllowed(p.ik))
      .sort((a, b) => a.raised - b.raised || a.ik.localeCompare(b.ik))
      .map(p => p.ik)
    if (stage.sid && this.hand && seats.has(f.me)) hands.push(f.me)
    const invite = awaiting
      .filter(r => r.to === f.me)
      .sort((a, b) => b.v - a.v || b.at - a.at || b.id.localeCompare(a.id))[0]
    const moderator = f.moderator(f.me)
    const view: StageView = {
      ...stage,
      ...(stage.sid && seats.has(f.me) && seats.size > 8 ? stageMesh(f.me, stage, f.media()) : {}),
      hands: [...new Set(hands)],
      invited: invite?.id ?? null,
      moderator,
      lowered,
      invitations,
      muteUntil,
      scheduled: !!this.event,
      manageable: moderator
        ? [...new Set([...f.seats, ...stage.muted, ...stage.keptOut])].filter(f.above)
        : [],
      older: f.seats.filter(
        ik => ik !== f.me && (this.present.get(ik)?.arrival ?? -Infinity) < f.now - f.ttl
      ),
    }
    const changed = JSON.stringify(this.view) !== JSON.stringify(view)
    if (changed) this.view = view
    return changed
  }
}
