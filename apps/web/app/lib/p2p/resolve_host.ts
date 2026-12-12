import type { DeliveryState } from '../channel_follows'
import { rulesBase } from '../perms_load'
import type { SumDelta } from './acl/summary'
import {
  AclRoom,
  type AclItem,
  type Carried,
  type Disowned,
  type Drops,
  type ProofCand,
  type Purgeable,
  type Reapply,
  type Restored,
  type Plan,
  type PlanReq,
  type Judged,
  type Shown,
  type WireCheck,
} from './acl_room'
import type { AdmitOpts } from './acl/admit'
import type { EvalLimits } from './acl/rules'
import type { ContentEv } from './acl/visibility'
import type { CheckedWire2 } from './event_v2'
import type { StoredEval } from './eval_store'
import type { CpRefusal } from './acl/checkpoint'
import type { Signed, Verified, Verify } from './acl_room_checkpoint'
import type { SigJob } from './keys'
import type { VerifyPool } from './verify_pool'

// Where the ACL evaluator of P2P servers runs. In the browser a Web Worker keeps an AclRoom per
// room (its index, evaluation and merge caches), so an evaluation never blocks the page; elsewhere
// (tests, or a browser without workers) it runs in this thread. Replies that can change the
// current state carry what changed since the last reply for that room (acl_room.ts SumDelta).

type JudgeWire = (id: string, wire: CheckedWire2, now: number) => Promise<Judged>

export interface AclHost {
  storeRun<T>(
    room: string,
    write: (judge: JudgeWire) => Promise<T>,
    restore: () => Promise<void>
  ): Promise<T | null>
  // Replaces what is known of a room with its stored events; the delta is the whole state, `fresh`
  // the events admitted again (stored without a record this build reads), `refused` stored events
  // that aren't admitted (an import). `check`: imported content to decide. `ev`: the evaluation
  // stored last (eval_store.ts), taken when it is of exactly these events (`adopted`).
  load(
    room: string,
    acl: AclItem[],
    contents: ContentEv[],
    check?: { id: string; w: CheckedWire2 }[],
    bodiless?: string[],
    evicted?: string[],
    ev?: unknown
  ): Promise<Loaded>
  // The current evaluation to store, when it changed since the last one.
  evalOut(room: string): Promise<StoredEval | null>
  // The wire checks of events from a peer (null: the room isn't held here).
  check(room: string, raws: unknown[]): Promise<WireCheck[] | null>
  // `later`: the reply carries no delta; the page asks for it once a run of events is in (`delta`).
  acl(room: string, id: string, w: CheckedWire2, now: number, later?: boolean): Promise<Decided>
  delta(room: string): Promise<SumDelta | null>
  content(room: string, id: string, w: CheckedWire2, now: number): Promise<Judged>
  plan(room: string, q: PlanReq): Promise<Plan>
  followReports(
    room: string,
    versions: Record<string, string>
  ): Promise<Record<string, DeliveryState>>
  display(room: string, ids: string[], me?: string): Promise<(Shown | null)[]>
  history(room: string, ik: string, ids: string[]): Promise<boolean[]>
  diff(room: string, from: string[], have: string[], limit: number): Promise<string[]>
  // Storage (acl_room.ts): what to drop, proofs worth posting, purgeable bodies, bodies wanted
  // back, bodies purged or restored, and what a member may be sent.
  drops(room: string, mine?: string): Promise<Dropped>
  proofs(room: string, a: string, dev: string, ikh: string, devs?: string[]): Promise<ProofCand[]>
  purgeable(room: string, only?: string[]): Promise<Purgeable>
  wanted(room: string): Promise<string[]>
  bodies(room: string, ids: string[], have: boolean, evicted?: boolean): Promise<null>
  acks(room: string, me: string): Promise<string[]>
  unhold(room: string, ids: string[]): Promise<null>
  restorable(room: string, ids: string[], viewed: boolean): Promise<boolean[]>
  viewable(room: string, ik: string, chs: (string | null)[]): Promise<boolean[]>
  lastSent(room: string, a: string, ch: string, root?: string): Promise<number | null>
  // Flows: our denies to re-apply, and what a lost device did after `t`.
  // `from`: an old copy and its upgrade, whose concurrent kicks and bans of ours count too.
  reapply(
    room: string,
    me: string,
    exclude?: string[],
    from?: { room: string; up: string }
  ): Promise<Reapply[]>
  counted(room: string, ids: string[]): Promise<boolean[]>
  stopped(room: string, ids: string[]): Promise<boolean[]>
  carried(room: string, up: string): Promise<Carried | null>
  disown(room: string, ik: string, dk: string, witnesses: string[], own?: number): Promise<Disowned>
  // Checkpoints (acl_room_checkpoint.ts): the signer's pass; a transfer adopted into an empty
  // room (null: adopted), with the state it shows; up to `budget` more events verified.
  checkpoint(room: string, sigs: Record<string, string>): Promise<Signed | null>
  adopt(room: string, t: unknown): Promise<Adopted>
  verifyStep(room: string, now: number, budget: number): Promise<Stepped>
  drop(room: string): void
}

// `ids`: the events adopted, in the transfer's order.
export interface Adopted {
  why: CpRefusal | null
  ids: string[] | null
  delta: SumDelta | null
}

// `state`: the room's verification now (null: none, as after a load from storage).
export interface Stepped {
  done: Verified | null
  state: Verify | null
  delta: SumDelta | null
}

// What storage drops, and the change it makes to the state's heads.
export interface Dropped extends Drops {
  delta: SumDelta | null
}

export interface Decided {
  out: Judged
  delta: SumDelta | null
}

export interface Loaded extends Restored {
  adopted: boolean
  delta: SumDelta | null
}

export type HostRequest =
  | {
      id: number
      op: 'load'
      room: string
      acl: AclItem[]
      contents: ContentEv[]
      check?: { id: string; w: CheckedWire2 }[]
      bodiless?: string[]
      evicted?: string[]
      ev?: unknown
    }
  | { id: number; op: 'evalOut'; room: string }
  | { id: number; op: 'check'; room: string; raws: unknown[] }
  | {
      id: number
      op: 'acl'
      room: string
      ev: string
      w: CheckedWire2
      now: number
      later?: boolean
    }
  | { id: number; op: 'content'; room: string; ev: string; w: CheckedWire2; now: number }
  | { id: number; op: 'delta'; room: string }
  | { id: number; op: 'plan'; room: string; q: PlanReq }
  | { id: number; op: 'followReports'; room: string; versions: Record<string, string> }
  | { id: number; op: 'display'; room: string; ids: string[]; me?: string }
  | { id: number; op: 'history'; room: string; ik: string; ids: string[] }
  | { id: number; op: 'diff'; room: string; from: string[]; have: string[]; limit: number }
  | { id: number; op: 'drops'; room: string; mine?: string }
  | { id: number; op: 'proofs'; room: string; a: string; dev: string; ikh: string; devs?: string[] }
  | { id: number; op: 'purgeable'; room: string; only?: string[] }
  | { id: number; op: 'wanted'; room: string }
  | { id: number; op: 'bodies'; room: string; ids: string[]; have: boolean; evicted?: boolean }
  | { id: number; op: 'acks'; room: string; me: string }
  | { id: number; op: 'unhold'; room: string; ids: string[] }
  | { id: number; op: 'restorable'; room: string; ids: string[]; viewed: boolean }
  | { id: number; op: 'viewable'; room: string; ik: string; chs: (string | null)[] }
  | { id: number; op: 'last'; room: string; a: string; ch: string; root?: string }
  | {
      id: number
      op: 'reapply'
      room: string
      me: string
      exclude?: string[]
      from?: { room: string; up: string }
    }
  | { id: number; op: 'counted'; room: string; ids: string[] }
  | { id: number; op: 'stopped'; room: string; ids: string[] }
  | { id: number; op: 'carried'; room: string; up: string }
  | {
      id: number
      op: 'disown'
      room: string
      ik: string
      dk: string
      witnesses: string[]
      own?: number
    }
  | { id: number; op: 'checkpoint'; room: string; sigs: Record<string, string> }
  | { id: number; op: 'adopt'; room: string; t: unknown }
  | { id: number; op: 'verifyStep'; room: string; now: number; budget: number }
  | { id: number; op: 'drop'; room: string }
  // The account's evaluator limits, for every room made after it (sent first).
  | { id: number; op: 'local'; local: EvalLimits }
  // Where the worker loads the shared permission rules from (sent before anything else). A
  // failed load replies `{id: 0, err}`.
  | { id: number; op: 'rules'; base: string }

export type HostReply = { id: number; ok: unknown } | { id: number; err: string }

const roomOf = (rooms: Map<string, AclRoom>, room: string, opts?: Partial<AdmitOpts>) => {
  let r = rooms.get(room)
  if (!r) {
    r = new AclRoom(room, opts)
    rooms.set(room, r)
  }
  return r
}

// One request against the rooms a host keeps.
export const runRequest = (
  rooms: Map<string, AclRoom>,
  m: HostRequest,
  opts?: Partial<AdmitOpts>
): unknown => {
  switch (m.op) {
    case 'load': {
      const r = new AclRoom(m.room, opts)
      rooms.set(m.room, r)
      const out = r.restore(m.acl, m.contents, m.check, m.bodiless, m.evicted, m.ev)
      return { ...out, delta: r.delta() } satisfies Loaded
    }
    case 'evalOut':
      return rooms.get(m.room)?.evalOut() ?? null
    case 'check':
      return rooms.get(m.room)?.checkWires(m.raws) ?? null
    case 'acl': {
      const r = roomOf(rooms, m.room, opts)
      const out = r.receiveAcl(m.ev, m.w, m.now)
      const moved = !m.later && (out.s === 'A' || out.s === 'U')
      return { out, delta: moved ? r.delta() : null } satisfies Decided
    }
    case 'delta':
      return rooms.get(m.room)?.delta() ?? null
    case 'content':
      return roomOf(rooms, m.room, opts).receiveContent(m.ev, m.w, m.now)
    case 'plan':
      return roomOf(rooms, m.room, opts).plan(m.q)
    case 'followReports':
      return roomOf(rooms, m.room, opts).followReports(m.versions)
    case 'display':
      return roomOf(rooms, m.room, opts).display(m.ids, m.me)
    case 'history':
      return roomOf(rooms, m.room, opts).history(m.ik, m.ids)
    case 'diff':
      return roomOf(rooms, m.room, opts).aclDiff(m.from, m.have, m.limit)
    case 'drops': {
      const r = roomOf(rooms, m.room, opts)
      const d = r.drops(m.mine)
      return { ...d, delta: d.acl.length ? r.delta() : null } satisfies Dropped
    }
    case 'proofs':
      return roomOf(rooms, m.room, opts).proofs({ a: m.a, dev: m.dev, ikh: m.ikh }, m.devs)
    case 'purgeable':
      return roomOf(rooms, m.room, opts).purgeable(m.only)
    case 'wanted':
      return roomOf(rooms, m.room, opts).wanted()
    case 'bodies':
      roomOf(rooms, m.room, opts).bodies(m.ids, m.have, m.evicted)
      return null
    case 'acks':
      return roomOf(rooms, m.room, opts).acks(m.me)
    case 'unhold':
      roomOf(rooms, m.room, opts).unhold(m.ids)
      return null
    case 'restorable':
      return roomOf(rooms, m.room, opts).restorable(m.ids, m.viewed)
    case 'viewable':
      return roomOf(rooms, m.room, opts).viewable(m.ik, m.chs)
    case 'last':
      return roomOf(rooms, m.room, opts).lastSent(m.a, m.ch, m.root)
    case 'reapply': {
      const here = roomOf(rooms, m.room, opts)
      const own = here.reapply(m.me, m.exclude)
      const old = m.from && rooms.get(m.from.room)
      if (!m.from || !old) return own
      return [...own, ...here.admissible(m.me, old.outside(m.me, m.from.up, m.exclude))]
    }
    case 'counted':
      return roomOf(rooms, m.room, opts).counted(m.ids)
    case 'stopped':
      return roomOf(rooms, m.room, opts).stopped(m.ids)
    case 'carried':
      return roomOf(rooms, m.room, opts).carried(m.up)
    case 'disown':
      return roomOf(rooms, m.room, opts).disown(m.ik, m.dk, m.witnesses, m.own)
    case 'checkpoint':
      return rooms.get(m.room)?.checkpointForm(m.sigs) ?? null
    case 'adopt': {
      const r = new AclRoom(m.room, opts)
      const cur = rooms.get(m.room)
      let why = r.adoptCheckpoint(m.t)
      if (!why && cur && !cur.replaceableBy(r)) why = 'shape'
      if (!why) rooms.set(m.room, r)
      return why
        ? ({ why, ids: null, delta: null } satisfies Adopted)
        : ({ why, ids: r.r.order.slice(), delta: r.delta() } satisfies Adopted)
    }
    case 'verifyStep': {
      const r = rooms.get(m.room)
      const done = r?.verifyStep(m.now, m.budget) ?? null
      return {
        done,
        state: r?.verifyState() ?? null,
        delta: done && r ? r.delta() : null,
      } satisfies Stepped
    }
    case 'drop':
      rooms.delete(m.room)
      return null
  }
}

// A request in the worker (p2p.worker.ts): an AclRoom per room, kept between requests, made with
// the limits `local` set.
export const serveAcl = (
  rooms: Map<string, AclRoom>,
  m: HostRequest,
  post: (r: HostReply) => void,
  opts: Partial<AdmitOpts>,
  pool?: VerifyPool | null
) => {
  if (m.op === 'rules') return
  if (m.op === 'local') {
    opts.local = m.local
    return
  }
  // With a pool, a batch's signatures are checked across it: wire checks, and the events of a
  // checkpoint before its first verification step.
  const r = rooms.get('room' in m ? m.room : '')
  const verify = pool ? (jobs: SigJob[]) => pool.verify(jobs) : null
  const fail = (err: unknown) =>
    post({ id: m.id, err: err instanceof Error ? err.message : String(err) })
  if (verify && r && m.op === 'check') {
    void r.checkWiresBy(m.raws, verify).then(ok => post({ id: m.id, ok }), fail)
    return
  }
  if (verify && r && m.op === 'verifyStep') {
    void r.preverify(verify).then(() => {
      try {
        post({ id: m.id, ok: runRequest(rooms, m, opts) })
      } catch (err) {
        fail(err)
      }
    }, fail)
    return
  }
  try {
    const ok = runRequest(rooms, m, opts)
    if (m.op !== 'drop') post({ id: m.id, ok })
  } catch (err) {
    post({ id: m.id, err: err instanceof Error ? err.message : String(err) })
  }
}

export type Body<T> = T extends unknown ? Omit<T, 'id'> : never

export abstract class HostBase implements AclHost {
  protected abstract dispatch<T>(m: Body<HostRequest>): Promise<T>
  private writing = new Map<string, { done: Promise<void>; restored?: () => void }>()

  // Readers can inspect only committed admissions. On an aborted write, let the load from
  // storage replace the evaluator before servicing readers queued for this room.
  async storeRun<T>(
    room: string,
    write: (judge: JudgeWire) => Promise<T>,
    restore: () => Promise<void>
  ): Promise<T | null> {
    while (this.writing.has(room)) await this.writing.get(room)!.done
    let release!: () => void
    const writer = {
      done: new Promise<void>(resolve => {
        release = resolve
      }),
      restored: undefined as (() => void) | undefined,
    }
    this.writing.set(room, writer)
    const finish = () => {
      if (this.writing.get(room) === writer) this.writing.delete(room)
      release()
    }
    try {
      return await write(async (ev, w, now) =>
        w.ev.L === 'a'
          ? (await this.dispatch<Decided>({ op: 'acl', room, ev, w, now, later: true })).out
          : this.dispatch<Judged>({ op: 'content', room, ev, w, now })
      )
    } catch {
      writer.restored = finish
      try {
        await restore()
      } finally {
        if (this.writing.get(room) === writer) this.drop(room)
      }
      return null
    } finally {
      finish()
    }
  }

  // One request, as the typed methods below send it.
  request<T>(m: Body<HostRequest>): Promise<T> {
    return this.call<T>(m)
  }
  protected call<T>(m: Body<HostRequest>): Promise<T> {
    const pending = 'room' in m && this.writing.get(m.room)
    if (!pending) return this.dispatch<T>(m)
    if (m.op === 'load' && pending.restored) {
      const finish = pending.restored
      return this.dispatch<T>(m).then(result => {
        finish()
        return result
      })
    }
    return pending.done.then(() => this.call<T>(m))
  }
  load(
    room: string,
    acl: AclItem[],
    contents: ContentEv[],
    check?: { id: string; w: CheckedWire2 }[],
    bodiless?: string[],
    evicted?: string[],
    ev?: unknown
  ) {
    return this.call<Loaded>({
      op: 'load',
      room,
      acl,
      contents,
      ...(check ? { check } : {}),
      ...(bodiless?.length ? { bodiless } : {}),
      ...(evicted?.length ? { evicted } : {}),
      ...(ev !== undefined ? { ev } : {}),
    })
  }
  evalOut(room: string) {
    return this.call<StoredEval | null>({ op: 'evalOut', room })
  }
  check(room: string, raws: unknown[]) {
    return this.call<WireCheck[] | null>({ op: 'check', room, raws })
  }
  acl(room: string, ev: string, w: CheckedWire2, now: number, later = false) {
    return this.call<Decided>({ op: 'acl', room, ev, w, now, ...(later ? { later } : {}) })
  }
  delta(room: string) {
    return this.call<SumDelta | null>({ op: 'delta', room })
  }
  content(room: string, ev: string, w: CheckedWire2, now: number) {
    return this.call<Judged>({ op: 'content', room, ev, w, now })
  }
  plan(room: string, q: PlanReq) {
    return this.call<Plan>({ op: 'plan', room, q })
  }
  followReports(room: string, versions: Record<string, string>) {
    return this.call<Record<string, DeliveryState>>({ op: 'followReports', room, versions })
  }
  display(room: string, ids: string[], me?: string) {
    return this.call<(Shown | null)[]>({ op: 'display', room, ids, ...(me ? { me } : {}) })
  }
  history(room: string, ik: string, ids: string[]) {
    return this.call<boolean[]>({ op: 'history', room, ik, ids })
  }
  diff(room: string, from: string[], have: string[], limit: number) {
    return this.call<string[]>({ op: 'diff', room, from, have, limit })
  }
  drops(room: string, mine?: string) {
    return this.call<Dropped>({ op: 'drops', room, ...(mine ? { mine } : {}) })
  }
  proofs(room: string, a: string, dev: string, ikh: string, devs?: string[]) {
    return this.call<ProofCand[]>({ op: 'proofs', room, a, dev, ikh, ...(devs ? { devs } : {}) })
  }
  purgeable(room: string, only?: string[]) {
    return this.call<Purgeable>({ op: 'purgeable', room, ...(only ? { only } : {}) })
  }
  wanted(room: string) {
    return this.call<string[]>({ op: 'wanted', room })
  }
  bodies(room: string, ids: string[], have: boolean, evicted?: boolean) {
    return this.call<null>({ op: 'bodies', room, ids, have, ...(evicted ? { evicted } : {}) })
  }
  acks(room: string, me: string) {
    return this.call<string[]>({ op: 'acks', room, me })
  }
  unhold(room: string, ids: string[]) {
    return this.call<null>({ op: 'unhold', room, ids })
  }
  restorable(room: string, ids: string[], viewed: boolean) {
    return this.call<boolean[]>({ op: 'restorable', room, ids, viewed })
  }
  viewable(room: string, ik: string, chs: (string | null)[]) {
    return this.call<boolean[]>({ op: 'viewable', room, ik, chs })
  }
  lastSent(room: string, a: string, ch: string, root?: string) {
    return this.call<number | null>({ op: 'last', room, a, ch, ...(root ? { root } : {}) })
  }
  reapply(room: string, me: string, exclude?: string[], from?: { room: string; up: string }) {
    return this.call<Reapply[]>({
      op: 'reapply',
      room,
      me,
      ...(exclude?.length ? { exclude } : {}),
      ...(from ? { from } : {}),
    })
  }
  stopped(room: string, ids: string[]) {
    return this.call<boolean[]>({ op: 'stopped', room, ids })
  }

  carried(room: string, up: string) {
    return this.call<Carried | null>({ op: 'carried', room, up })
  }

  counted(room: string, ids: string[]) {
    return this.call<boolean[]>({ op: 'counted', room, ids })
  }
  disown(room: string, ik: string, dk: string, witnesses: string[], own = -1) {
    return this.call<Disowned>({ op: 'disown', room, ik, dk, witnesses, own })
  }
  checkpoint(room: string, sigs: Record<string, string>) {
    return this.call<Signed | null>({ op: 'checkpoint', room, sigs })
  }
  adopt(room: string, t: unknown) {
    return this.call<Adopted>({ op: 'adopt', room, t })
  }
  verifyStep(room: string, now: number, budget: number) {
    return this.call<Stepped>({ op: 'verifyStep', room, now, budget })
  }
  abstract drop(room: string): void
}

export class LocalHost extends HostBase {
  rooms = new Map<string, AclRoom>()
  constructor(private opts?: Partial<AdmitOpts>) {
    super()
  }
  protected async dispatch<T>(m: Body<HostRequest>) {
    return runRequest(this.rooms, { ...m, id: 0 } as HostRequest, this.opts) as T
  }
  drop(room: string) {
    this.rooms.delete(room)
  }
}

export interface WorkerLike {
  postMessage(m: unknown): void
  onmessage: ((e: MessageEvent) => void) | null
  onerror: ((e: unknown) => void) | null
  terminate(): void
}

// The evaluator in a worker. Requests run in order; if the worker fails or cannot load the
// permission rules, its rooms are lost: the owner reloads them (`onLost`) into this thread, which
// serves every request from then on.
export class WorkerHost extends HostBase {
  private worker: WorkerLike | null
  private seq = 0
  private jobs = new Map<number, { done: (r: unknown) => void; fail: (e: Error) => void }>()
  private local: LocalHost | null = null
  onLost: (() => void) | null = null

  constructor(
    make: () => WorkerLike,
    private limits?: EvalLimits
  ) {
    super()
    this.worker = make()
    this.worker.onmessage = e => this.reply(e.data as HostReply)
    this.worker.onerror = () => this.fallBack()
    this.worker.postMessage({ id: 0, op: 'rules', base: rulesBase() } satisfies HostRequest)
    if (limits) this.worker.postMessage({ id: 0, op: 'local', local: limits } satisfies HostRequest)
  }

  private reply(m: HostReply) {
    if (m.id === 0 && 'err' in m) return this.fallBack()
    const job = this.jobs.get(m.id)
    if (!job) return
    this.jobs.delete(m.id)
    if ('err' in m) job.fail(new Error(m.err))
    else job.done(m.ok)
  }

  private fallBack() {
    if (!this.worker) return
    this.worker.terminate()
    this.worker = null
    this.local = new LocalHost({ local: this.limits })
    const jobs = [...this.jobs.values()]
    this.jobs.clear()
    for (const j of jobs) j.fail(new Error('acl host lost'))
    this.onLost?.()
  }

  protected dispatch<T>(m: Body<HostRequest>): Promise<T> {
    if (!this.worker) return (this.local as LocalHost)['call']<T>(m)
    const id = ++this.seq
    return new Promise<T>((done, fail) => {
      this.jobs.set(id, { done: done as (r: unknown) => void, fail })
      ;(this.worker as WorkerLike).postMessage({ ...m, id } as HostRequest)
    })
  }

  drop(room: string) {
    if (this.worker)
      this.worker.postMessage({ id: ++this.seq, op: 'drop', room } satisfies HostRequest)
    else this.local?.drop(room)
  }

  // Whether requests still go to the worker.
  get live() {
    return this.worker !== null
  }

  stop() {
    this.worker?.terminate()
    this.worker = null
  }
}
