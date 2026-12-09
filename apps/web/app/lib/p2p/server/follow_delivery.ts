// Delivery runs in the tab that owns the device's room writer. A receiving room may have
// several such devices; the signed projection collapses their independent deliveries.
import * as devicesOps from './devices'
import * as views from './views'
import { followState, type DeliveryState, type FollowEnd } from '../../channel_follows'
import { isOff } from '../../features/switches'
import { waitFor } from '../automation_runner'
import { contentMax, copyFiles, sizeOf } from '../content'
import { serverWire, type EventRecord } from '../db'
import { stripped } from '../dag'
import { copyReceipt, expired } from '../disappear'
import { sortKeyOf } from '../event_v1'
import { validate2 } from '../event_v2'
import { followOf, type SourceSubscription } from '../follow_records'
import { membershipOf, can, channelPermsOf, P } from '../state'
import { followManagerBits } from '../acl/rules'
import type { Shown } from '../acl_room'
import type { ServerCtx } from './context'
import { FollowEvidence } from './follow_evidence'
import { switchesIn } from './messages'

type Fields = Record<string, unknown>
type Pair = { at: number; room: string; follow: SourceSubscription; version: string }
type Sight = { record: EventRecord; shown: Shown | null }
const slot = (room: string, id: string) => room + '|' + id

function mayDeliver(cx: ServerCtx, room: string, ch: string, ik: string) {
  const s = cx.sumOf(room)
  return (
    membershipOf(s, ik) === 'join' &&
    (channelPermsOf(s, ik, ch) & P.ViewChannel) !== 0 &&
    (s.intake[ch]?.by !== 'managers' || can(s, ik, followManagerBits())) &&
    (s.members[ik]?.timeoutUntil ?? -Infinity) <= cx.clock.now()
  )
}

export function stateAt(
  cx: ServerCtx,
  room: string,
  fol: SourceSubscription,
  reported?: DeliveryState
): DeliveryState {
  const dst = cx.sumOf(room),
    source = cx.sumOf(fol.src)
  const seesSource = cx.myMembership(fol.src) === 'join' && views.canViewCh(cx, fol.src, fol.sch)
  const sourceKnown = cx.myMembership(fol.src) === 'join'
  const destSwitch = switchesIn(cx, room, fol.ch).on('follow_in')
  const sourceMark = source.followWrites['fwr:' + fol.id]
  const channel = source.channels[fol.sch]
  let end: FollowEnd | null =
    typeof reported === 'object' && 'ended' in reported ? reported.ended : null
  if (sourceKnown && channel?.gone === true) end = 'source_deleted'
  else if (seesSource && sourceMark?.gone === true) end = 'removed_by_source'
  else if (seesSource && source.annc[fol.sch]?.on === false) end = 'not_announcement'
  const srcEnabled = seesSource
    ? !isOff(switchesIn(cx, fol.src, fol.sch).on('follow_out'))
    : !(typeof reported === 'object' && 'paused' in reported && reported.paused === 'source_off')
  const owner =
    membershipOf(dst, fol.keeper) !== 'join'
      ? 'gone'
      : seesSource &&
          (membershipOf(source, fol.keeper) !== 'join' ||
            (channelPermsOf(source, fol.keeper, fol.sch) & P.ViewChannel) === 0)
        ? 'no'
        : 'yes'
  return followState({
    ended: end,
    site: !isOff(switchesIn(cx, room, fol.ch).on('following')),
    follow_out: srcEnabled,
    follow_in_server: !isOff(destSwitch) || destSwitch.at !== 'server',
    follow_in_channel: !isOff(destSwitch) || destSwitch.at !== 'channel',
    owner,
    source_live: !seesSource || source.fwr[fol.id]?.ch === fol.sch,
  })
}

async function recent(cx: ServerCtx, room: string, ch: string, since: number, cap: number) {
  const tx = cx.db.transaction('events', 'readonly')
  const range = IDBKeyRange.bound([room, ch, sortKeyOf(since, 0, '')], [room, ch, '￿'])
  let cur = await tx.store.index('room_chan_sort').openCursor(range, 'prev')
  const records: EventRecord[] = []
  while (cur && records.length < cap) {
    // The delivery cache can outlive the visible timeline. A deadline needs
    // only its header here, never a second copy of its content.
    const row = cur.value
    records.push(row.disappearAt === undefined ? row : stripped(row))
    cur = await cur.continue()
  }
  await tx.done
  const verdicts = await cx.host.display(
    room,
    records.map(r => r.id)
  )
  return records.map((record, i) => ({ record, shown: verdicts[i] }))
}

export class FollowDelivery {
  private evidence = new FollowEvidence()
  private timer: unknown = null
  private due = Infinity
  private started = false
  private running = false
  private dirty = false
  private generation = 0
  private firstSeen = new Map<string, number>()
  private snapshots = new Map<string, { seq: number; since: number; rows: Sight[] }>()
  private rates: number[] = []
  private publishes: { at: number }[] = []
  private lastLive = new Map<string, number>()
  readonly states = new Map<string, { version: string; state: DeliveryState }>()
  readonly errors = new Map<string, string>()
  constructor(private cx: ServerCtx) {}

  // This writer counts accepted publishes across its local peer rooms. Repeats and withdrawals use no slot.
  reservePublish() {
    const now = this.cx.clock.now()
    this.publishes = this.publishes.filter(t => t.at > now - 60000)
    if (this.publishes.length >= this.cx.local.follow.publishPerMin)
      return { wait: Math.max(1, Math.ceil((this.publishes[0].at + 60000 - now) / 1000)) }
    const seat = { at: now }
    this.publishes.push(seat)
    return {
      cancel: () => {
        this.publishes = this.publishes.filter(t => t !== seat)
      },
    }
  }

  start() {
    this.started = true
    this.change()
  }
  stop() {
    this.started = false
    this.generation++
    this.cx.clock.clear(this.timer)
    this.timer = null
    this.due = Infinity
    this.firstSeen.clear()
    this.snapshots.clear()
    this.rates = []
  }
  change(delay = 100) {
    if (!this.started) return
    this.dirty = true
    if (this.running) return
    this.schedule(delay)
  }
  private schedule(ms: number) {
    const at = this.cx.clock.now() + ms
    if (this.timer !== null && this.due <= at) return
    this.cx.clock.clear(this.timer)
    this.due = at
    this.timer = this.cx.clock.set(() => {
      this.timer = null
      this.due = Infinity
      void this.pass()
    }, ms)
  }
  private async pass() {
    if (!this.started || this.running) return
    this.running = true
    this.dirty = false
    const gen = this.generation
    try {
      const current = new Set<string>()
      for (const room of devicesOps.joinedRooms(this.cx)) {
        const dst = this.cx.sumOf(room)
        const follows = Object.values(dst.fol)
        if (!follows.length) continue
        const versions: Record<string, string> = {}
        for (const raw of follows) {
          const stamp = dst.followWrites['fol:' + String(raw.id)]
          if (typeof stamp?.event === 'string') versions[String(raw.id)] = stamp.event
        }
        const reports = await this.cx.host.followReports(room, versions)
        for (const raw of follows) {
          if (!this.started || gen !== this.generation) return
          const follow = followOf(raw),
            stamp = dst.followWrites['fol:' + String(raw.id)]
          if (!follow || typeof stamp?.at !== 'number' || typeof stamp.event !== 'string') continue
          const id = slot(room, follow.id)
          current.add(id)
          try {
            await this.sync(
              { room, follow, at: stamp.at, version: stamp.event },
              reports[follow.id],
              gen
            )
          } catch (e) {
            if (this.started)
              this.errors.set(id, e instanceof Error ? e.message : 'Delivery could not complete')
          }
        }
      }
      for (const map of [this.errors, this.states, this.lastLive])
        for (const id of map.keys()) if (!current.has(id)) map.delete(id)
    } finally {
      this.running = false
      if (this.dirty && this.started) this.schedule(100)
    }
  }
  private async view(room: string, ch: string, since: number) {
    const cx = this.cx,
      seq = cx.rooms.get(room)?.lastSeq ?? 0,
      key = slot(room, ch),
      previous = this.snapshots.get(key)
    // The time window advances in whole minutes. A new signed event invalidates this place immediately.
    const floor = Math.max(0, Math.floor(since / 60000) * 60000)
    if (previous?.seq === seq && previous.since === floor) return previous.rows
    const rows = await recent(cx, room, ch, floor, cx.local.follow.outbox)
    this.snapshots.set(key, { seq, since: floor, rows })
    if (this.snapshots.size > 256) this.snapshots.delete(this.snapshots.keys().next().value!)
    return rows
  }
  private ready(task: string, p: Pair) {
    const cx = this.cx,
      f = p.follow,
      now = cx.clock.now()
    const members = [cx.me, ...cx.sync.linksOf(p.room).map(l => l.ik)].filter(
      ik =>
        mayDeliver(cx, p.room, f.ch, ik) &&
        membershipOf(cx.sumOf(f.src), ik) === 'join' &&
        (channelPermsOf(cx.sumOf(f.src), ik, f.sch) & P.ViewChannel) !== 0
    )
    const lag = waitFor(task, members, cx.me)
    if (lag === null) return false
    const due = (this.firstSeen.get(task) ?? now) + lag
    if (!this.firstSeen.has(task)) this.firstSeen.set(task, now)
    if (this.firstSeen.size > cx.local.follow.outbox)
      this.firstSeen.delete(this.firstSeen.keys().next().value!)
    if (due > now) {
      this.schedule(due - now)
      return false
    }
    this.rates = this.rates.filter(t => t > now - 60000)
    if (this.rates.length >= cx.local.follow.deliverPerMin) {
      this.schedule(this.rates[0] + 60000 - now)
      return false
    }
    return true
  }
  private async send(p: Pair, id: string, kind: string, c: Fields, gen: number) {
    if (!this.ready(id, p) || !this.started || gen !== this.generation) return false
    if (sizeOf(c) > contentMax(c)) {
      this.errors.set(slot(p.room, p.follow.id), 'A post was too long to deliver')
      return false
    }
    let sent = false
    await this.cx.locked(p.room, async () => {
      if (
        !this.started ||
        gen !== this.generation ||
        this.cx.sumOf(p.room).followWrites['fol:' + p.follow.id]?.event !== p.version ||
        !mayDeliver(this.cx, p.room, p.follow.ch, this.cx.me)
      )
        return
      await this.cx.emitNow(p.room, kind, () => c, { L: 'c' })
      this.rates.push(this.cx.clock.now())
      this.firstSeen.delete(id)
      this.errors.delete(slot(p.room, p.follow.id))
      sent = true
    })
    return sent
  }
  private async sync(p: Pair, known: DeliveryState | undefined, gen: number) {
    const { room, follow: f, version } = p,
      cx = this.cx,
      now = cx.clock.now(),
      key = slot(room, f.id)
    const horizon = now - cx.local.follow.horizonMs
    const dst = await this.view(room, f.ch, horizon)
    const current = stateAt(cx, room, f, known)
    const previous = this.states.get(key)
    if (
      previous?.version !== version ||
      JSON.stringify(previous.state) !== JSON.stringify(current)
    ) {
      this.states.set(key, { version, state: current })
      cx.changed(room)
    }
    const inSource = cx.myMembership(f.src) === 'join'
    if (!inSource || !mayDeliver(cx, room, f.ch, cx.me)) return
    const src = cx.sumOf(f.src)
    const carries =
      typeof current === 'object' && ('ended' in current || current.paused === 'source_off')
    if (
      (carries && JSON.stringify(current) !== JSON.stringify(known)) ||
      (current === 'live' && known !== undefined && known !== 'live')
    ) {
      const why =
        typeof current === 'object'
          ? 'ended' in current
            ? current.ended
            : current.paused
          : undefined
      const s = typeof current === 'object' ? ('ended' in current ? 'ended' : 'paused') : 'live'
      await this.send(
        p,
        'state:' + key + ':' + version + ':' + s + ':' + (why ?? ''),
        'fstate',
        { ch: f.ch, f: f.id, s, ...(why ? { why } : {}) },
        gen
      )
    }
    if (!views.canViewCh(cx, f.src, f.sch) || !src.channels[f.sch]) return
    if (current !== 'live') this.lastLive.set(key, now)
    const copies = new Map<string, Sight[]>()
    const delivered = new Set<string>()
    for (const sight of dst) {
      if (
        sight.record.type === 'fcopy' &&
        sight.record.copyReceipt &&
        (sight.record.disappearAt !== undefined || sight.record.expired)
      )
        delivered.add(sight.record.copyReceipt)
      const label = sight.shown?.follow
      if (sight.record.type === 'fcopy' && label?.id === f.id) {
        const group = copies.get(label.original)
        if (group) group.push(sight)
        else copies.set(label.original, [sight])
      }
    }
    const source = await this.view(f.src, f.sch, horizon)
    for (const { record: r, shown: sourceRow } of source) {
      if (!this.started || gen !== this.generation) return
      if (r.type !== 'msg' || r.thread || r.disappearAt !== undefined || !sourceRow) continue
      const callbacks = copies.get(r.id) ?? []
      if (!callbacks.length && delivered.size && delivered.has(copyReceipt(f.id, r.id))) continue
      if (callbacks.some(v => v.shown?.hidden?.why === 'redacted')) continue
      const copy = callbacks[0]
      if (copy && expired(copy.record, now)) continue
      const deleted = sourceRow.hidden?.why === 'redacted' || r.redacted
      const publication = sourceRow.publication
      if (copy && (deleted || (publication?.event && publication.publishedAt === null))) {
        const why = deleted ? 'deleted' : 'unpublished'
        await this.send(
          p,
          'gone:' + f.id + ':' + r.id + ':' + why,
          'fgone',
          { ch: f.ch, f: f.id, src: r.id, why, mark: copy.shown?.follow?.mark },
          gen
        )
        continue
      }
      if (
        current !== 'live' ||
        sourceRow.hidden ||
        publication?.publishedAt == null ||
        (!copy && publication.publishedAt < Math.max(p.at, horizon, this.lastLive.get(key) ?? 0))
      )
        continue
      const marker = publication.event ?? publication.automatic
      if (!marker) continue
      if (!copy) {
        const original = serverWire(r),
          m = await cx.db.get('events', marker)
        if (!original.c || !m) continue
        const checked = validate2(original, f.src)
        if (!checked.ok) continue
        const od = await this.evidence.forDevice(cx, f.src, checked.wire)
        if (!od) continue
        const files = copyFiles(original.c)
        const sent = await this.send(
          p,
          r.id,
          'fcopy',
          {
            ch: f.ch,
            f: f.id,
            o: original,
            od,
            [publication.event ? 'p' : 'pa']: serverWire(m),
            an: cx.profileName(r.sender, f.src),
            body: original.c.body,
            ...(original.c.att ? { att: original.c.att } : {}),
          },
          gen
        )
        // The receiving room serves a copy's files from its members: the deliverer holds them.
        if (sent) for (const f of files) cx.deps.dms.autoFetch(r.sender, f)
      } else if (sourceRow.edit) {
        const edit = await cx.db.get('events', sourceRow.edit)
        if (!edit || edit.sender !== r.sender || edit.effTs < (this.lastLive.get(key) ?? 0))
          continue
        const applied = copy.shown?.follow?.edit
          ? await cx.db.get('events', copy.shown.follow.edit)
          : undefined
        const old = applied ? serverWire(applied).c?.e : undefined
        if (old && JSON.stringify(old) === JSON.stringify(serverWire(edit))) continue
        const ev = validate2(serverWire(edit), f.src)
        if (!ev.ok) continue
        const od = r.dev === edit.dev ? null : await this.evidence.forDevice(cx, f.src, ev.wire)
        if (r.dev !== edit.dev && !od) continue
        await this.send(
          p,
          edit.id,
          'fedit',
          { ch: f.ch, f: f.id, e: ev.wire, ...(od ? { od } : {}) },
          gen
        )
      }
    }
  }
}
