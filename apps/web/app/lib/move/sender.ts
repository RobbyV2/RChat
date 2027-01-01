// The old device's side of a move: it offers what it holds, takes the new device's plan, and
// sends each account in turn: a sign-in grant, then the settings, then each P2P identity. Each
// part waits for the new device's result before the next begins. After a dropped connection
// the channel carries on by itself; after either device started over, the offer is made again
// and the new device answers with what it already applied, so nothing is sent twice.
import type { Clock } from '../clock'
import {
  accountPart,
  configPart,
  decodeMessage,
  dumpPart,
  filesPart,
  encodeData,
  encodeFrame,
  type Frame,
  type Manifest,
  type Plan,
  type PlannedAccount,
  type Approval,
  type ResultState,
} from './frames'
import {
  ENCRYPTION_READY,
  FILES_TOO_BIG,
  Meter,
  NEEDS_ACCOUNT,
  SIGN_IN_YOURSELF,
  item,
  type Item,
} from './items'
import type { Redeem } from './protocol'

export interface Port {
  readonly protobuf?: boolean
  send(message: Uint8Array): Promise<void>
  // Stops acknowledging what arrives, so the other device waits, until released.
  hold?(on: boolean): void
}

export interface Granted {
  id: string
  grant: string
}

export interface SenderDeps {
  // What binds a grant for one account to this pairing.
  binding(origin: string, username: string): Redeem
  // Asks the account's site for a sign-in grant. A refusal is its reason.
  grant(origin: string, username: string, binding: Redeem): Promise<Granted | { refused: string }>
  revoke(origin: string, username: string, id: string): Promise<void>
  // The account's settings as config text, or null when there are none to send.
  config(origin: string, username: string): Promise<string | null>
  // The identity's data, and its files when asked for. P2P pauses on this device from here
  // on, as after a file export.
  dump(origin: string, username: string, local: string, files: boolean): Promise<Dumped>
  // Approves the new device's encryption device for the account, from the text its approval
  // code would show.
  approve(origin: string, username: string, ask: string): Promise<Approval>
  // Bytes the path in use still lets through, or null when it has no limit.
  room?(): number | null
}

export interface Dumped {
  dump: Uint8Array
  files: SentFiles | null
}

// The files of an identity, written piece by piece under the pair's key.
export interface SentFiles {
  head: { id: string; salt: string }
  bytes: number
  write(piece: (part: Uint8Array) => Promise<void>): Promise<void>
}

export type SenderPhase = 'offering' | 'moving' | 'paused' | 'done' | 'cancelled' | 'failed'

const CHUNK = 256 * 1024
const RESTART = Symbol('restart')

interface Waiting {
  settle(value: Frame | typeof RESTART): void
}

export class Sender {
  items: Item[] = []
  phase: SenderPhase = 'offering'
  error: string | null = null
  readonly meter: Meter
  private waits = new Map<string, Waiting>()
  private gates: (() => void)[] = []
  private paused = false
  private stopped = false
  private sending = new Set<() => void>()
  private grants = new Map<string, { origin: string; username: string; id: string }>()
  private run = 0

  constructor(
    private port: Port,
    private manifest: Manifest,
    private deps: SenderDeps,
    clock: Clock,
    private changed: () => void = () => {}
  ) {
    this.meter = new Meter(clock)
    for (const a of manifest.accounts) {
      this.items.push(item(accountPart(a.origin, a.username), 'account', a.origin, a.username))
      if (a.settings)
        this.items.push(item(configPart(a.origin, a.username), 'settings', a.origin, a.username))
      for (const i of a.identities) {
        this.items.push(
          item(dumpPart(a.origin, a.username, i.local), 'identity', a.origin, a.username, i.name)
        )
        if (manifest.files && i.filesBytes > 0)
          this.items.push(
            item(
              filesPart(a.origin, a.username, i.local),
              'files',
              a.origin,
              a.username,
              i.name,
              i.filesBytes
            )
          )
      }
    }
  }

  private find(id: string) {
    return this.items.find(i => i.id === id)
  }

  private set(id: string, patch: Partial<Item>) {
    const i = this.find(id)
    if (i) Object.assign(i, patch)
    this.changed()
  }

  // A restart may arrive while the send is still blocked, before anyone awaits the reply.
  private wait(key: string) {
    if (this.stopped) throw new Error('stopped')
    const reply = Promise.withResolvers<Frame | typeof RESTART>()
    this.waits.set(key, {
      settle: value => {
        this.waits.delete(key)
        reply.resolve(value)
      },
    })
    return async () => {
      const value = await reply.promise
      if (value === RESTART || this.stopped) throw RESTART
      return value
    }
  }

  private async gate() {
    while (this.paused && !this.stopped) await new Promise<void>(done => this.gates.push(done))
    if (this.stopped) throw new Error('stopped')
  }

  private open() {
    for (const go of this.gates.splice(0)) go()
  }

  private async send(bytes: Uint8Array) {
    if (this.stopped) throw RESTART
    const sent = Promise.withResolvers<void>()
    this.sending.add(sent.resolve)
    try {
      this.port.send(bytes).then(sent.resolve, sent.reject)
      await sent.promise
      if (this.stopped) throw RESTART
    } finally {
      this.sending.delete(sent.resolve)
    }
  }

  private say(f: Frame) {
    return this.send(encodeFrame(f, this.port.protobuf))
  }

  // A message from the new device.
  message(bytes: Uint8Array) {
    if (this.stopped) return
    const m = decodeMessage(bytes)
    if (m.is === 'malformed')
      return this.fail('The other device sent something this one cannot read')
    if (m.is !== 'frame') return
    const f = m.frame
    switch (f.kind) {
      case 'plan':
        this.waits.get('plan')?.settle(f)
        return
      case 'result':
        this.waits.get(f.part)?.settle(f)
        return
      case 'approved':
        return
      case 'pause':
        this.paused = true
        if (this.phase === 'moving') this.phase = 'paused'
        this.changed()
        return
      case 'resume':
        this.unpause()
        return
      case 'abort':
        this.stop('cancelled', f.reason ?? null)
        return
      case 'manifest':
      case 'account':
      case 'part':
      case 'end':
      case 'done':
        return
    }
  }

  // The other device started over: offer again, and send only what it has not applied.
  restarted() {
    if (this.stopped || this.phase === 'done') return
    for (const w of [...this.waits.values()]) w.settle(RESTART)
  }

  pause() {
    if (this.paused || this.stopped) return
    this.paused = true
    if (this.phase === 'moving') this.phase = 'paused'
    void this.say({ kind: 'pause' }).catch(() => {})
    this.changed()
  }

  resume() {
    if (!this.paused || this.stopped) return
    void this.say({ kind: 'resume' }).catch(() => {})
    this.unpause()
  }

  private unpause() {
    this.paused = false
    if (this.phase === 'paused') this.phase = 'moving'
    this.open()
    this.changed()
  }

  // The other device may be offline. Never wait for it before revoking unused grants.
  async cancel(reason?: string) {
    if (this.stopped) return
    void this.say({ kind: 'abort', reason }).catch(() => {})
    this.stop('cancelled', reason ?? null)
  }

  private fail(error: string) {
    void this.say({ kind: 'abort', reason: error }).catch(() => {})
    this.stop('failed', error)
  }

  // Stops on this device without ending the move for the other: the screen closed, and the
  // move can be picked up again. Grants not yet used are revoked.
  detach() {
    this.stop('cancelled', null)
  }

  private stop(phase: SenderPhase, error: string | null) {
    if (this.stopped) return
    this.stopped = true
    this.phase = phase
    this.error = error
    for (const interrupt of this.sending) interrupt()
    for (const w of [...this.waits.values()]) w.settle(RESTART)
    this.open()
    void this.revokeLeft()
    this.changed()
  }

  // Runs the move to its end. Resolves when it is done, cancelled or failed.
  async start(): Promise<SenderPhase> {
    while (!this.stopped) {
      const run = ++this.run
      try {
        await this.once()
        if (!this.stopped) {
          this.phase = 'done'
          this.changed()
        }
        return this.phase
      } catch (e) {
        if (this.stopped) return this.phase
        if (e !== RESTART || run !== this.run) {
          this.fail(e instanceof Error ? e.message : String(e))
          return this.phase
        }
      }
    }
    return this.phase
  }

  private async once() {
    this.phase = this.paused ? 'paused' : 'offering'
    this.changed()
    const planned = this.wait('plan')
    await this.say(this.manifest)
    const plan = (await planned()) as Plan
    if (plan.id !== this.manifest.id) throw new Error('The other device answered another move')
    const done = new Set(plan.done)
    this.phase = this.paused ? 'paused' : 'moving'
    for (const a of this.manifest.accounts) {
      const p = plan.accounts.find(x => x.origin === a.origin && x.username === a.username)
      await this.account(a, p, done)
    }
    await this.say({ kind: 'done' })
    await this.revokeLeft()
  }

  private async revokeLeft() {
    const left = [...this.grants.values()]
    this.grants.clear()
    await Promise.all(left.map(g => this.deps.revoke(g.origin, g.username, g.id).catch(() => {})))
  }

  private settle(id: string, state: ResultState, reason?: string | null) {
    this.set(id, { state, reason: reason ?? null })
  }

  private async account(
    a: Manifest['accounts'][number],
    p: PlannedAccount | undefined,
    done: Set<string>
  ) {
    const part = accountPart(a.origin, a.username)
    const skipRest = (reason: string) => {
      if (a.settings) this.settle(configPart(a.origin, a.username), 'skipped', reason)
      for (const i of a.identities) {
        this.settle(dumpPart(a.origin, a.username, i.local), 'skipped', reason)
        this.settle(filesPart(a.origin, a.username, i.local), 'skipped', reason)
      }
    }
    if (!p || p.refused) {
      this.settle(part, 'refused', p?.refused ?? SIGN_IN_YOURSELF)
      return skipRest(NEEDS_ACCOUNT)
    }
    await this.gate()
    if (!p.signIn) this.settle(part, 'already')
    else if (done.has(part)) this.settle(part, 'done')
    else {
      this.set(part, { state: 'moving' })
      // A grant from before the move started over is never used: it is revoked first.
      const stale = this.grants.get(part)
      if (stale) {
        this.grants.delete(part)
        await this.deps.revoke(stale.origin, stale.username, stale.id).catch(() => {})
      }
      const granted = await this.deps.grant(
        a.origin,
        a.username,
        this.deps.binding(a.origin, a.username)
      )
      if (this.stopped) {
        if (!('refused' in granted))
          await this.deps.revoke(a.origin, a.username, granted.id).catch(() => {})
        throw new Error('stopped')
      }
      if ('refused' in granted) {
        this.settle(part, 'refused', SIGN_IN_YOURSELF)
        await this.say({ kind: 'result', part, state: 'refused', reason: granted.refused })
        return skipRest(NEEDS_ACCOUNT)
      }
      this.grants.set(part, { origin: a.origin, username: a.username, id: granted.id })
      const answered = this.wait(part)
      await this.say({ kind: 'account', part, id: granted.id, grant: granted.grant })
      const r = (await answered()) as Extract<Frame, { kind: 'result' }>
      // A grant the new device did not sign in with is of no use: it is revoked now.
      this.grants.delete(part)
      // An approval belongs to this exact account result. A later, unrelated
      // request cannot ask the old device to approve another device.
      if (r.state === 'done' && r.ask && !this.stopped) {
        const state = await this.deps
          .approve(a.origin, a.username, r.ask)
          .catch(() => 'skipped' as const)
        if (this.stopped) return
        if (state === 'approved') this.set(part, { note: ENCRYPTION_READY })
        await this.say({ kind: 'approved', part, state })
      }
      if (r.state !== 'done')
        await this.deps.revoke(a.origin, a.username, granted.id).catch(() => {})
      this.settle(part, r.state, r.state === 'refused' ? SIGN_IN_YOURSELF : r.reason)
      if (r.state === 'refused' || r.state === 'skipped') return skipRest(NEEDS_ACCOUNT)
    }
    const config = configPart(a.origin, a.username)
    if (a.settings) {
      if (!p.settings) this.settle(config, 'skipped')
      else if (done.has(config)) this.settle(config, 'done')
      else {
        const text = await this.deps.config(a.origin, a.username).catch(() => null)
        if (this.stopped) throw new Error('stopped')
        if (text === null) this.settle(config, 'skipped')
        else await this.part(config, 'config', new TextEncoder().encode(text))
      }
    }
    for (const i of a.identities) {
      const id = dumpPart(a.origin, a.username, i.local)
      const how = p.identities.find(x => x.local === i.local)?.how ?? 'skip'
      const files = filesPart(a.origin, a.username, i.local)
      const wantFiles = this.manifest.files && i.filesBytes > 0
      if (how === 'skip') {
        this.settle(id, 'skipped')
        this.settle(files, 'skipped')
        continue
      }
      if (done.has(id) && (!wantFiles || done.has(files))) {
        this.settle(id, 'done')
        this.settle(files, 'done')
        continue
      }
      // An identity that cannot be read here is left out; the rest of the move goes on.
      const out = await this.deps
        .dump(a.origin, a.username, i.local, wantFiles)
        .catch((e: unknown) => (e instanceof Error ? e.message : 'It could not be read'))
      if (this.stopped) throw new Error('stopped')
      if (typeof out === 'string') {
        this.settle(id, 'refused', out)
        this.settle(files, 'skipped')
        continue
      }
      if (done.has(id)) this.settle(id, 'done')
      else await this.part(id, 'dump', out.dump)
      if (!wantFiles) continue
      if (!out.files || this.find(id)?.state !== 'done') this.settle(files, 'skipped')
      else await this.files(files, out.files)
    }
  }

  // Streams an identity's files, piece by piece; nothing is held whole.
  private async files(id: string, files: SentFiles) {
    await this.gate()
    const room = this.deps.room?.() ?? null
    if (room !== null && files.bytes > room) return this.settle(id, 'skipped', FILES_TOO_BIG)
    this.set(id, { state: 'moving', done: 0, total: files.bytes })
    const answered = this.wait(id)
    await this.say({ kind: 'part', part: id, what: 'files', size: files.bytes, head: files.head })
    let sent = 0
    await files.write(async piece => {
      for (let at = 0; at < piece.length; at += CHUNK) {
        await this.gate()
        const chunk = piece.subarray(at, at + CHUNK)
        await this.send(encodeData(chunk))
        this.meter.add(chunk.length)
        sent += chunk.length
        this.set(id, { done: Math.min(files.bytes, sent) })
      }
    })
    await this.say({ kind: 'end', part: id })
    const r = (await answered()) as Extract<Frame, { kind: 'result' }>
    this.settle(id, r.state, r.reason)
  }

  private async part(id: string, what: 'config' | 'dump', bytes: Uint8Array) {
    await this.gate()
    this.set(id, { state: 'moving', done: 0, total: bytes.length })
    const answered = this.wait(id)
    await this.say({ kind: 'part', part: id, what, size: bytes.length })
    for (let at = 0; at < bytes.length; at += CHUNK) {
      await this.gate()
      const chunk = bytes.subarray(at, at + CHUNK)
      await this.send(encodeData(chunk))
      this.meter.add(chunk.length)
      this.set(id, { done: Math.min(bytes.length, at + chunk.length) })
    }
    await this.say({ kind: 'end', part: id })
    const r = (await answered()) as Extract<Frame, { kind: 'result' }>
    this.settle(id, r.state, r.reason)
  }
}
