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
  type ManifestIdentity,
  type Plan,
  type PartKind,
  type ResultState,
  accountPart,
  configPart,
  dumpPart,
  filesPart,
} from './frames'
import { ENCRYPTION_READY, ENCRYPTION_WAITS, Meter, item, type Item } from './items'
import type { Port } from './sender'

export interface Applied {
  state: ResultState
  reason?: string
}

export interface ReceiverDeps {
  // Signs this device in to the account with the old device's grant.
  signIn(
    origin: string,
    username: string,
    id: string,
    grant: string,
    signal: AbortSignal
  ): Promise<Applied>
  // Applies the account's settings from config text.
  applyConfig(origin: string, username: string, text: string): Promise<Applied>
  // Imports an identity's data the way the plan says.
  applyDump(
    origin: string,
    username: string,
    local: string,
    how: Exclude<How, 'skip'>,
    bytes: Uint8Array,
    offered: ManifestIdentity
  ): Promise<Applied>
  // The text this device's approval code would show for the account, once its encryption
  // device waits for approval; null when encryption is off, ready already, or nothing came.
  approval(origin: string, username: string, signal: AbortSignal): Promise<string | null>
  // Reads an identity's files as they arrive. `progress` gets the bytes stored so far.
  applyFiles(
    origin: string,
    username: string,
    local: string,
    head: { id: string; salt: string },
    stream: ReadableStream<Uint8Array>,
    progress: (done: number) => void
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
  'waiting' | 'deciding' | 'moving' | 'paused' | 'done' | 'cancelled' | 'failed'

// The largest settings or identity part this device takes.
export const PART_MAX = 512 * 1024 * 1024
// What a files part may add to the bytes it announced: frame and file headers.
export const filesMax = (size: number) => size + Math.ceil(size / 8) + 64 * 1024 * 1024
// Bytes waiting to be handled before the old device is made to wait, and when it may go on.
const HOLD_ABOVE = 8 * 1024 * 1024
const HOLD_BELOW = 2 * 1024 * 1024
// Chunks the files import may have waiting before more are fed to it.
const FEED_AHEAD = 8

interface Incoming {
  part: string
  what: PartKind
  size: number
  bytes: Uint8Array | null
  got: number
  // A files part goes straight into the import as it arrives.
  feed: ReadableStreamDefaultController<Uint8Array> | null
  applying: Promise<Applied> | null
  // Resolves when the import asks for more.
  pulled: (() => void) | null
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
  private readonly abort = new AbortController()
  private queued = 0
  private asked = new Set<string>()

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

  private async say(f: Frame) {
    return this.port.send(encodeFrame(f, this.port.protobuf))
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
      for (const i of a.identities) {
        const wanted = (p?.identities.find(x => x.local === i.local)?.how ?? 'skip') !== 'skip'
        row(dumpPart(a.origin, a.username, i.local), 'identity', i.name, wanted)
        if (m.files && i.filesBytes > 0) {
          const id = filesPart(a.origin, a.username, i.local)
          row(id, 'files', i.name, wanted)
          this.set(id, { total: i.filesBytes })
        }
      }
    }
  }

  // A message from the old device. Messages are handled one at a time, in order.
  message(bytes: Uint8Array) {
    if (this.stopped) return
    // Cancellation must interrupt a pending sign-in or a plan awaiting a decision.
    const message = decodeMessage(bytes)
    if (message.is === 'frame' && message.frame.kind === 'abort')
      return this.stop('cancelled', message.frame.reason ?? null)
    this.queued += bytes.length
    if (this.queued > HOLD_ABOVE) this.port.hold?.(true)
    this.queue = this.queue
      .then(() => this.handle(message))
      .catch(e => this.fail(String(e)))
      .then(() => {
        this.queued -= bytes.length
        if (this.queued < HOLD_BELOW) this.port.hold?.(false)
      })
  }

  // The old device started over. It offers again; nothing to do until then.
  restarted() {
    this.drop()
  }

  // Ends a part that will not finish: a files import keeps what it has stored.
  private drop() {
    try {
      this.incoming?.feed?.close()
    } catch {
      // Closed already.
    }
    this.incoming?.pulled?.()
    this.incoming = null
  }

  private async handle(m: ReturnType<typeof decodeMessage>) {
    if (this.stopped) return
    if (m.is === 'malformed')
      return this.fail('The other device sent something this one cannot read')
    if (m.is === 'unknown') return
    if (m.is === 'data') return this.data(m.bytes)
    const f = m.frame
    switch (f.kind) {
      case 'manifest':
        return this.offered(f)
      case 'account':
        return this.account(f)
      case 'part':
        if (f.what === 'files') return this.filesStart(f)
        if (f.size > PART_MAX)
          return this.fail('That is more than this device can take in one part')
        this.incoming = {
          part: f.part,
          what: f.what,
          size: f.size,
          bytes: null,
          got: 0,
          feed: null,
          applying: null,
          pulled: null,
        }
        this.set(f.part, { state: 'moving', done: 0, total: f.size })
        return
      case 'end':
        return this.end(f.part)
      case 'result':
        // The old device could not get a grant for this account.
        this.set(f.part, {
          state: f.state === 'refused' ? 'refused' : 'skipped',
          reason: f.reason ?? null,
        })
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
      case 'approved':
        if (this.asked.has(f.part))
          this.set(f.part, { note: f.state === 'approved' ? ENCRYPTION_READY : ENCRYPTION_WAITS })
        return
      case 'plan':
        return
    }
  }

  private async offered(m: Manifest) {
    this.manifest = m
    this.drop()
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

  private async finish(part: string, applied: Applied, ask?: string) {
    if (this.stopped) return
    if (applied.state === 'done' || applied.state === 'already') {
      this.done.add(part)
      this.persist()
    }
    this.set(part, { state: applied.state, reason: applied.reason ?? null })
    await this.say({ kind: 'result', part, state: applied.state, reason: applied.reason, ask })
  }

  private async account(f: Extract<Frame, { kind: 'account' }>) {
    const [tag, origin, username] = f.part.split('\n')
    const p = tag === 'account' && origin && username ? this.planned(origin, username) : undefined
    if (!p || !p.signIn || p.refused || f.part !== accountPart(origin, username))
      return this.finish(f.part, { state: 'skipped', reason: 'Not asked for' })
    if (this.done.has(f.part)) return this.finish(f.part, { state: 'done' })
    this.set(f.part, { state: 'moving' })
    const applied = await this.deps.signIn(origin, username, f.id, f.grant, this.abort.signal)
    if (this.stopped) return
    const ask =
      applied.state === 'done'
        ? await this.deps.approval(origin, username, this.abort.signal).catch(() => null)
        : null
    if (ask) this.asked.add(f.part)
    await this.finish(f.part, applied, ask ?? undefined)
  }

  private filesStart(f: Extract<Frame, { kind: 'part' }>) {
    const [tag, origin, username, local] = f.part.split('\n')
    const p = origin && username ? this.planned(origin, username) : undefined
    const wanted =
      tag === 'files' &&
      !!local &&
      f.part === filesPart(origin, username, local) &&
      !!f.head &&
      !!p &&
      (p.identities.find(x => x.local === local)?.how ?? 'skip') !== 'skip' &&
      this.done.has(dumpPart(origin, username, local))
    const incoming: Incoming = {
      part: f.part,
      what: 'files',
      size: f.size,
      bytes: null,
      got: 0,
      feed: null,
      applying: null,
      pulled: null,
    }
    this.incoming = incoming
    if (!wanted || !f.head) return
    const head = f.head
    const stream = new ReadableStream<Uint8Array>(
      {
        start: controller => {
          incoming.feed = controller
        },
        pull: () => {
          incoming.pulled?.()
          incoming.pulled = null
        },
        cancel: () => {
          incoming.feed = null
          incoming.pulled?.()
          incoming.pulled = null
        },
      },
      new CountQueuingStrategy({ highWaterMark: FEED_AHEAD })
    )
    this.set(f.part, { state: 'moving', done: 0, total: f.size })
    incoming.applying = this.deps
      .applyFiles(origin, username, local, head, stream, done =>
        this.set(f.part, { done: Math.min(done, f.size) })
      )
      .catch(e => ({
        state: 'refused' as const,
        reason: e instanceof Error ? e.message : 'The files could not be read',
      }))
      .finally(() => {
        // The import ended: what still arrives for it is dropped.
        incoming.feed = null
        incoming.pulled?.()
        incoming.pulled = null
      })
  }

  private data(bytes: Uint8Array): void | Promise<void> {
    const cur = this.incoming
    if (!cur) return
    if (cur.what === 'files') {
      cur.got += bytes.length
      if (cur.got > filesMax(cur.size)) return this.fail('The other device sent more than it said')
      this.meter.add(bytes.length)
      const feed = cur.feed
      if (!feed) return
      feed.enqueue(bytes.slice())
      if ((feed.desiredSize ?? 1) > 0) return
      // The import is behind: the next message waits until it asks for more.
      return new Promise<void>(go => {
        cur.pulled = go
      })
    }
    if (!bytes.length) return
    if (cur.got + bytes.length > cur.size)
      return this.fail('The other device sent more than it said')
    cur.bytes ??= new Uint8Array(cur.size)
    cur.bytes.set(bytes, cur.got)
    cur.got += bytes.length
    this.meter.add(bytes.length)
    this.set(cur.part, { done: cur.got })
  }

  private async end(part: string) {
    const cur = this.incoming
    this.incoming = null
    if (!cur || cur.part !== part) return
    if (cur.what === 'files') {
      if (!cur.applying) return this.finish(part, { state: 'skipped', reason: 'Not asked for' })
      try {
        cur.feed?.close()
      } catch {
        // The import ended the stream already.
      }
      return this.finish(part, await cur.applying)
    }
    if (cur.got !== cur.size)
      return this.finish(part, { state: 'refused', reason: 'It arrived incomplete' })
    const whole = cur.bytes ?? new Uint8Array()
    const [tag, origin, username, local] = part.split('\n')
    const p = origin && username ? this.planned(origin, username) : undefined
    const signedIn =
      !!p && !p.refused && (!p.signIn || this.done.has(accountPart(origin, username)))
    if (!signedIn) return this.finish(part, { state: 'skipped', reason: 'Not signed in here' })
    if (cur.what === 'config' && tag === 'config') {
      if (!p.settings || part !== configPart(origin, username))
        return this.finish(part, { state: 'skipped', reason: 'Not asked for' })
      return this.finish(
        part,
        await this.deps.applyConfig(origin, username, new TextDecoder().decode(whole))
      )
    }
    if (cur.what === 'dump' && tag === 'dump' && local) {
      const how = p.identities.find(x => x.local === local)?.how ?? 'skip'
      const offered = this.manifest?.accounts
        .find(a => a.origin === origin && a.username === username)
        ?.identities.find(i => i.local === local)
      if (!offered || how === 'skip' || part !== dumpPart(origin, username, local))
        return this.finish(part, { state: 'skipped', reason: 'Not asked for' })
      return this.finish(
        part,
        await this.deps.applyDump(origin, username, local, how, whole, offered)
      )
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
    void this.say({ kind: 'abort', reason }).catch(() => {})
    this.stop('cancelled', reason ?? null)
  }

  // Stops on this device without ending the move for the other: the screen closed, and the
  // move can be picked up again from what was applied.
  detach() {
    this.stop('cancelled', null)
  }

  private fail(error: string) {
    if (this.stopped) return
    void this.say({ kind: 'abort', reason: error }).catch(() => {})
    this.stop('failed', error)
  }

  private stop(phase: ReceiverPhase, error: string | null) {
    if (this.stopped) return
    this.stopped = true
    this.abort.abort()
    this.phase = phase
    this.error = error
    this.drop()
    this.changed()
  }
}
