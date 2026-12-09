// The new device's side of a move: it reads the old device's offer, answers with what it wants
// and how (its plan), signs in with each grant, and applies the settings and P2P identities as
// they arrive. What it applied is kept for the tab, so a move picked up after a reload goes on
// from there.
import type { Clock } from '../clock'
import {
  decodeMessage,
  encodeFrame,
  type Frame,
  type How,
  type Manifest,
  type Plan,
  type PartKind,
  type ResultState,
  accountPart,
  configPart,
  dumpPart,
} from './frames'
import { Meter, item, type Item } from './items'
import type { Port } from './sender'

export interface Applied {
  state: ResultState
  reason?: string
}

export interface ReceiverDeps {
  // Signs this device in to the account with the old device's grant.
  signIn(origin: string, username: string, id: string, grant: string): Promise<Applied>
  // Applies the account's settings from config text.
  applyConfig(origin: string, username: string, text: string): Promise<Applied>
  // Imports an identity's data the way the plan says.
  applyDump(
    origin: string,
    username: string,
    local: string,
    how: Exclude<How, 'skip'>,
    bytes: Uint8Array
  ): Promise<Applied>
}

export interface Saved {
  plan: Plan
  done: string[]
}

export interface ReceiverStore {
  load(): Saved | null
  save(saved: Saved): void
}

export type ReceiverPhase =
  | 'waiting'
  | 'deciding'
  | 'moving'
  | 'paused'
  | 'done'
  | 'cancelled'
  | 'failed'

// The largest settings or identity part this device takes.
export const PART_MAX = 512 * 1024 * 1024

interface Incoming {
  part: string
  what: PartKind
  size: number
  chunks: Uint8Array[]
  got: number
}

export class Receiver {
  items: Item[] = []
  phase: ReceiverPhase = 'waiting'
  error: string | null = null
  manifest: Manifest | null = null
  readonly meter: Meter
  private plan: Plan | null = null
  private done = new Set<string>()
  private incoming: Incoming | null = null
  private queue: Promise<void> = Promise.resolve()
  private stopped = false

  constructor(
    private port: Port,
    private deps: ReceiverDeps,
    private store: ReceiverStore,
    // Asks the person what to take; the plan it resolves with goes to the old device.
    private decide: (manifest: Manifest) => Promise<Plan['accounts'] | null>,
    clock: Clock,
    private changed: () => void = () => {}
  ) {
    this.meter = new Meter(clock)
    const saved = store.load()
    if (saved) {
      this.plan = saved.plan
      this.done = new Set(saved.done)
    }
  }

  private say(f: Frame) {
    return this.port.send(encodeFrame(f))
  }

  private set(id: string, patch: Partial<Item>) {
    const i = this.items.find(x => x.id === id)
    if (i) Object.assign(i, patch)
    this.changed()
  }

  private persist() {
    if (this.plan) this.store.save({ plan: this.plan, done: [...this.done] })
  }

  private rows(m: Manifest, plan: Plan) {
    this.items = []
    for (const a of m.accounts) {
      const p = plan.accounts.find(x => x.origin === a.origin && x.username === a.username)
      const row = (id: string, kind: Item['kind'], name: string | null, wanted: boolean) => {
        const i = item(id, kind, a.origin, a.username, name)
        if (this.done.has(id)) i.state = 'done'
        else if (!wanted) i.state = 'skipped'
        this.items.push(i)
      }
      const acc = accountPart(a.origin, a.username)
      row(acc, 'account', null, !!p && !p.refused)
      if (p && !p.signIn && !p.refused) this.set(acc, { state: 'already' })
      if (p?.refused) this.set(acc, { state: 'refused', reason: p.refused })
      if (a.settings) row(configPart(a.origin, a.username), 'settings', null, !!p?.settings)
      for (const i of a.identities)
        row(
          dumpPart(a.origin, a.username, i.local),
          'identity',
          i.name,
          (p?.identities.find(x => x.local === i.local)?.how ?? 'skip') !== 'skip'
        )
    }
  }

  // A message from the old device. Messages are handled one at a time, in order.
  message(bytes: Uint8Array) {
    this.queue = this.queue.then(() => this.handle(bytes)).catch(e => this.fail(String(e)))
  }

  // The old device started over. It offers again; nothing to do until then.
  restarted() {
    this.incoming = null
  }

  private async handle(bytes: Uint8Array) {
    if (this.stopped) return
    const m = decodeMessage(bytes)
    if (m.is === 'malformed') return this.fail('The other device sent something this one cannot read')
    if (m.is === 'unknown') return
    if (m.is === 'data') return this.data(m.bytes)
    const f = m.frame
    switch (f.kind) {
      case 'manifest':
        return this.offered(f)
      case 'account':
        return this.account(f)
      case 'part':
        if (f.size > PART_MAX) return this.fail('That is more than this device can take in one part')
        this.incoming = { part: f.part, what: f.what, size: f.size, chunks: [], got: 0 }
        this.set(f.part, { state: 'moving', done: 0, total: f.size })
        return
      case 'end':
        return this.end(f.part)
      case 'result':
        // The old device could not get a grant for this account.
        this.set(f.part, { state: f.state === 'refused' ? 'refused' : 'skipped', reason: f.reason ?? null })
        return
      case 'pause':
        if (this.phase === 'moving') this.phase = 'paused'
        this.changed()
        return
      case 'resume':
        if (this.phase === 'paused') this.phase = 'moving'
        this.changed()
        return
      case 'abort':
        return this.stop('cancelled', f.reason ?? null)
      case 'done':
        this.phase = 'done'
        this.stopped = true
        this.changed()
        return
      case 'plan':
        return
    }
  }

  private async offered(m: Manifest) {
    this.manifest = m
    this.incoming = null
    if (!this.plan || this.plan.id !== m.id) {
      this.phase = 'deciding'
      this.changed()
      const accounts = await this.decide(m)
      if (this.stopped) return
      if (!accounts) return this.cancel()
      this.plan = { kind: 'plan', id: m.id, accounts, done: [] }
      this.done = new Set()
      this.persist()
    }
    const plan: Plan = { ...this.plan, done: [...this.done] }
    this.rows(m, plan)
    this.phase = 'moving'
    this.changed()
    await this.say(plan)
  }

  private planned(origin: string, username: string) {
    return this.plan?.accounts.find(a => a.origin === origin && a.username === username)
  }

  private async finish(part: string, applied: Applied) {
    if (applied.state === 'done' || applied.state === 'already') {
      this.done.add(part)
      this.persist()
    }
    this.set(part, { state: applied.state, reason: applied.reason ?? null })
    await this.say({ kind: 'result', part, state: applied.state, reason: applied.reason })
  }

  private async account(f: Extract<Frame, { kind: 'account' }>) {
    const [tag, origin, username] = f.part.split('\n')
    const p = tag === 'account' && origin && username ? this.planned(origin, username) : undefined
    if (!p || !p.signIn || p.refused)
      return this.finish(f.part, { state: 'skipped', reason: 'Not asked for' })
    if (this.done.has(f.part)) return this.finish(f.part, { state: 'done' })
    this.set(f.part, { state: 'moving' })
    await this.finish(f.part, await this.deps.signIn(origin, username, f.id, f.grant))
  }

  private data(bytes: Uint8Array) {
    const cur = this.incoming
    if (!cur) return
    cur.got += bytes.length
    if (cur.got > cur.size) return this.fail('The other device sent more than it said')
    cur.chunks.push(bytes.slice())
    this.meter.add(bytes.length)
    this.set(cur.part, { done: cur.got })
  }

  private async end(part: string) {
    const cur = this.incoming
    this.incoming = null
    if (!cur || cur.part !== part) return
    if (cur.got !== cur.size)
      return this.finish(part, { state: 'refused', reason: 'It arrived incomplete' })
    const whole = new Uint8Array(cur.size)
    let at = 0
    for (const c of cur.chunks) {
      whole.set(c, at)
      at += c.length
    }
    const [tag, origin, username, local] = part.split('\n')
    const p = origin && username ? this.planned(origin, username) : undefined
    const signedIn =
      !!p && !p.refused && (!p.signIn || this.done.has(accountPart(origin, username)))
    if (!signedIn) return this.finish(part, { state: 'skipped', reason: 'Not signed in here' })
    if (cur.what === 'config' && tag === 'config') {
      if (!p.settings) return this.finish(part, { state: 'skipped', reason: 'Not asked for' })
      return this.finish(
        part,
        await this.deps.applyConfig(origin, username, new TextDecoder().decode(whole))
      )
    }
    if (cur.what === 'dump' && tag === 'dump' && local) {
      const how = p.identities.find(x => x.local === local)?.how ?? 'skip'
      if (how === 'skip') return this.finish(part, { state: 'skipped', reason: 'Not asked for' })
      return this.finish(part, await this.deps.applyDump(origin, username, local, how, whole))
    }
    // A part of a kind this build does not apply.
    return this.finish(part, { state: 'skipped' })
  }

  pause() {
    if (this.phase !== 'moving') return
    this.phase = 'paused'
    void this.say({ kind: 'pause' })
    this.changed()
  }

  resume() {
    if (this.phase !== 'paused') return
    this.phase = 'moving'
    void this.say({ kind: 'resume' })
    this.changed()
  }

  async cancel(reason?: string) {
    if (this.stopped) return
    await this.say({ kind: 'abort', reason }).catch(() => {})
    this.stop('cancelled', reason ?? null)
  }

  private fail(error: string) {
    if (this.stopped) return
    void this.say({ kind: 'abort', reason: error }).catch(() => {})
    this.stop('failed', error)
  }

  private stop(phase: ReceiverPhase, error: string | null) {
    if (this.stopped) return
    this.stopped = true
    this.phase = phase
    this.error = error
    this.incoming = null
    this.changed()
  }
}
