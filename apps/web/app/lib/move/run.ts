// A move as the dialog drives it: the code and pairing, then the offer, the plan and the
// progress, on either device. One object per move; the dialog reads `view()` and calls the
// actions.
import { ask, sendTo } from '../asks'
import { refusalOf } from '../api_errors'
import type { Book } from '../client/book'
import type { Time } from '../clock'
import type { InstanceConnection } from '../instances'
import type { StorageLike } from '../settings'
import type { Manifest, Plan } from './frames'
import { MoveLink, type DirectTransport, type LinkEnd, type LinkPhase } from './link'
import {
  buildManifest,
  NOT_ALLOWED,
  conflicts,
  defaultPlan,
  type Choice,
  type Conflict,
  type Held,
} from './manifest'
import { totals, type Item, type Path, type Totals } from './items'
import { Offer, isRefused, normalizeCode, showCode, type Paired, type Scanned } from './protocol'
import { Receiver, type ReceiverDeps } from './receiver'
import { Sender, type SenderDeps } from './sender'
import {
  forgetMove,
  loadMove,
  saveLanded,
  saveManifest,
  savePair,
  saveProgress,
  saveSeat,
  type SavedMove,
} from './saved'
import { decodeMessage, encodeFrame } from './frames'
import { fromBase64Url, toBase64Url } from '../bytes'

// How long a closed screen may take to come back before its move stops here.
const RELEASE_MS = 200

export type Step =
  // The new device shows its code; the old device has not joined.
  | 'code'
  // The old device asks for the code.
  | 'enter'
  | 'connecting'
  | 'digits'
  | 'confirmed'
  // The old device chooses what to move; the new device waits for the offer.
  | 'choose'
  // The new device decides what to take.
  | 'plan'
  | 'moving'
  | 'done'
  | 'failed'

export type Failure =
  | LinkEnd
  // The site has moves off or is an older build.
  | 'unavailable'
  // No waiting code matched.
  | 'no-code'
  | 'busy'
  | 'cancelled'
  | 'error'

export const FAILURE_TEXT: Record<Failure, string> = {
  limit: "The site's limit for a move was reached.",
  expired: 'This code expired.',
  off: "This site can't move devices. Use a file instead.",
  replaced: 'This move was opened in another tab.',
  gone: 'The connection was lost.',
  'wrong-device': 'That is not the device you scanned.',
  mismatch: "The numbers didn't match. Start again with a new code.",
  broken: 'The connection was lost. Start again with a new code.',
  unavailable: "This site can't move devices. Use a file instead.",
  'no-code': "That code didn't work. Check it or get a new one.",
  busy: 'Too many moves right now. Try again in a moment.',
  cancelled: 'The move was cancelled.',
  error: 'Something went wrong. Try again.',
}

export interface MoveView {
  role: 'new' | 'old'
  step: Step
  failure: Failure | null
  detail: string | null
  origin: string
  code: string | null
  qr: string | null
  expires: number | null
  digits: string | null
  reconnecting: boolean
  paused: boolean
  path: Path
  limit: number | null
  manifest: Manifest | null
  plan: Plan['accounts'] | null
  conflicts: Conflict[]
  items: Item[]
  totals: Totals | null
}

export interface RunDeps {
  time: Time
  store: StorageLike
  // The site whose relay carries the move.
  site(origin: string): InstanceConnection
  held: Held
  book(): Book
  allowed(origin: string): boolean
  sender(paired: Paired): SenderDeps
  // `landed` keeps where each identity of the old device went on this one.
  receiver(
    paired: Paired,
    landed: { get(key: string): string | undefined; set(key: string, local: string): unknown }
  ): ReceiverDeps
  // The way to a direct connection between the devices, or null when the site has no
  // signaling for one.
  direct?(origin: string): DirectTransport | null
  // Whether this device's direct connections go only through a relay it or its site set up.
  relayed?(): boolean
  // Adds a site the old device browsed as a guest to this device's sites.
  addGuestSite?(site: Manifest['instances'][number]): void
}

const failureOf = (e: unknown): Failure => {
  const r = refusalOf(e)
  if (r.status === 404) return r.kind === 'off_site' ? 'unavailable' : 'no-code'
  if (r.status === 429 || r.status === 503) return 'busy'
  return 'error'
}

export class MoveRun {
  private listeners = new Set<() => void>()
  private link: MoveLink | null = null
  private sender: Sender | null = null
  private receiver: Receiver | null = null
  private qr: string | null = null
  private step: Step
  private failure: Failure | null = null
  private detail: string | null = null
  private origin: string
  private code: string | null = null
  private expires: number | null = null
  private limit: number | null = null
  private manifest: Manifest | null = null
  private plan: Plan['accounts'] | null = null
  private decided: ((plan: Plan['accounts'] | null) => void) | null = null
  private snapshot: MoveView | null = null
  private ended = false

  constructor(
    readonly role: 'new' | 'old',
    origin: string,
    private deps: RunDeps
  ) {
    this.origin = origin
    this.step = role === 'new' ? 'code' : 'enter'
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener)
    return () => {
      this.listeners.delete(listener)
    }
  }

  private changed = () => {
    this.snapshot = null
    for (const l of this.listeners) l()
  }

  view = (): MoveView => {
    if (this.snapshot) return this.snapshot
    const flow = this.sender ?? this.receiver
    const linkPhase: LinkPhase | null = this.link?.phase ?? null
    this.snapshot = {
      role: this.role,
      step: this.step,
      failure: this.failure,
      detail: this.detail,
      origin: this.origin,
      code: this.code ? showCode(this.code) : null,
      qr: this.step === 'code' ? this.qr : null,
      expires: this.expires,
      digits: this.link?.digits ?? null,
      reconnecting: linkPhase === 'reconnecting',
      paused: flow?.phase === 'paused',
      path: this.link?.isDirect ? (this.deps.relayed?.() ? 'relay' : 'direct') : 'site',
      limit: this.limit,
      manifest: this.manifest,
      plan: this.plan,
      conflicts:
        this.manifest && this.role === 'new' ? conflicts(this.manifest, this.deps.held) : [],
      items: flow ? flow.items.map(i => ({ ...i })) : [],
      totals: flow ? totals(flow.items, flow.meter) : null,
    }
    return this.snapshot
  }

  private fail(failure: Failure, detail: string | null = null) {
    if (this.ended) return
    this.ended = true
    this.failure = failure
    this.detail = detail
    this.step = 'failed'
    this.decided?.(null)
    this.decided = null
    ;(this.sender ?? this.receiver)?.detach()
    this.link?.close()
    forgetMove(this.deps.store)
    this.changed()
  }

  private open(
    seat: { slot: string; seat: string; scanned?: Uint8Array | null; paired?: Paired },
    offer?: Offer
  ) {
    const conn = this.deps.site(this.origin)
    this.link = new MoveLink(
      { role: this.role, origin: this.origin, ...seat },
      (slot, s) => conn.moveRelay(slot, s) as never,
      this.deps.time,
      {
        changed: () => this.linkChanged(),
        message: bytes => (this.sender ?? this.receiver)?.message(bytes),
        restarted: () => (this.sender ?? this.receiver)?.restarted(),
      },
      offer,
      this.deps.direct?.(this.origin) ?? null
    )
  }

  private linkChanged() {
    const link = this.link
    if (!link || this.ended) return
    switch (link.phase) {
      case 'waiting':
        break
      case 'pairing':
        this.step = 'connecting'
        break
      case 'checking':
        this.step = 'digits'
        break
      case 'confirmed':
        this.step = 'confirmed'
        break
      case 'linked':
        if (link.paired && this.step !== 'moving' && this.step !== 'plan' && this.step !== 'done')
          this.paired(link.paired)
        break
      case 'reconnecting':
        break
      case 'ended':
        if (this.step !== 'done') return this.fail(link.end ?? 'gone')
        break
    }
    this.changed()
  }

  // Both people confirmed: the flow starts.
  private paired(paired: Paired, saved: SavedMove | null = null) {
    savePair(this.deps.store, paired)
    if (this.role === 'old') {
      if (saved?.manifest) {
        const m = decodeMessage(fromBase64Url(saved.manifest))
        if (m.is === 'frame' && m.frame.kind === 'manifest') return this.send(paired, m.frame)
      }
      if (this.step !== 'choose') this.step = 'choose'
      return
    }
    if (this.receiver) return
    const store = this.deps.store
    const went = new Map(Object.entries(saved?.landed ?? {}))
    const landed = {
      get: (key: string) => went.get(key),
      set: (key: string, local: string) => {
        went.set(key, local)
        saveLanded(store, Object.fromEntries(went))
      },
    }
    this.receiver = new Receiver(
      this.link as MoveLink,
      this.deps.receiver(paired, landed),
      { load: () => saved?.progress ?? null, save: progress => saveProgress(store, progress) },
      manifest =>
        new Promise(resolve => {
          this.manifest = manifest
          this.plan = defaultPlan(manifest, this.deps.held)
          this.decided = resolve
          this.step = 'plan'
          this.changed()
        }),
      this.deps.time,
      () => this.flowChanged()
    )
    this.step = 'choose'
  }

  private flowChanged() {
    const flow = this.sender ?? this.receiver
    if (!flow || this.ended) return
    if (flow.phase === 'done') {
      this.step = 'done'
      forgetMove(this.deps.store)
    } else if (flow.phase === 'cancelled') return this.fail('cancelled', flow.error)
    else if (flow.phase === 'failed') return this.fail('error', flow.error)
    else if (flow.phase === 'moving' || flow.phase === 'paused') this.step = 'moving'
    this.changed()
  }

  // The new device: asks its site for a code and waits for the old device.
  async showCode() {
    if (this.ended || this.role !== 'new' || this.link) return
    if (!this.deps.allowed(this.origin)) return this.fail('unavailable')
    const offer = Offer.create()
    if (isRefused(offer)) return this.fail('error')
    try {
      const made = await sendTo(this.deps.site(this.origin), ask.moveSlot())
      if (this.ended) return
      if (!this.deps.allowed(this.origin)) return this.fail('unavailable')
      this.qr = offer.qr(this.origin, made.slot)
      this.code = made.code
      this.expires = made.expires_at * 1000
      saveSeat(this.deps.store, {
        role: 'new',
        origin: this.origin,
        slot: made.slot,
        seat: made.seat,
        expires: this.expires,
        limit: null,
      })
      this.open({ slot: made.slot, seat: made.seat }, offer)
      this.step = 'code'
      this.changed()
    } catch (e) {
      this.fail(failureOf(e))
    }
  }

  // The old device: claims the code it scanned or the person typed.
  async join(by: { scanned: Scanned } | { code: string; origin: string }) {
    if (this.ended || this.role !== 'old' || this.step !== 'enter') return
    this.origin = 'scanned' in by ? by.scanned.origin : by.origin
    if (!this.deps.allowed(this.origin)) return this.fail('unavailable')
    const code = 'code' in by ? normalizeCode(by.code) : null
    if ('code' in by && !code) return this.fail('no-code')
    this.step = 'connecting'
    this.changed()
    try {
      const claim = await sendTo(
        this.deps.site(this.origin),
        ask.moveClaim('scanned' in by ? { slot: by.scanned.slot } : { code: code as string })
      )
      if (this.ended) return
      if (!this.deps.allowed(this.origin)) return this.fail('unavailable')
      this.limit = claim.limit_bytes
      this.expires = claim.expires_at * 1000
      saveSeat(this.deps.store, {
        role: 'old',
        origin: this.origin,
        slot: claim.slot,
        seat: claim.seat,
        expires: this.expires,
        limit: this.limit,
      })
      this.open({
        slot: claim.slot,
        seat: claim.seat,
        scanned: 'scanned' in by ? by.scanned.fingerprint : null,
      })
    } catch (e) {
      this.fail(failureOf(e))
    }
  }

  // Picks up a move this tab was running before a reload. False when there is none.
  restore(): boolean {
    if (this.ended || this.link) return false
    const saved = loadMove(this.deps.store, this.deps.time.now())
    if (!saved || saved.role !== this.role || !saved.paired || !this.deps.allowed(saved.origin)) {
      if (saved) forgetMove(this.deps.store)
      return false
    }
    this.origin = saved.origin
    this.expires = saved.expires
    this.limit = saved.limit
    this.open({ slot: saved.slot, seat: saved.seat, paired: saved.paired })
    this.step = 'moving'
    this.paired(saved.paired, saved)
    this.changed()
    return true
  }

  matches() {
    this.link?.matches()
  }

  differs() {
    this.link?.differs()
  }

  // The old device: sends what the person chose. `files` are the bytes of downloaded files per
  // identity (by account key and local id) when the person chose to send them.
  move(chosen: readonly Choice[], files: ReadonlyMap<string, number> | null = null) {
    const paired = this.link?.paired
    if (this.role !== 'old' || !paired || this.sender) return
    const id = toBase64Url(crypto.getRandomValues(new Uint8Array(12)))
    const sized = (origin: string, username: string, local: string) =>
      files?.get(`${origin}\n${username}\n${local}`) ?? 0
    const book = this.deps.book()
    const visible = {
      ...book,
      instances: book.instances.filter(site => this.deps.allowed(site.origin)),
    }
    this.send(paired, buildManifest(visible, chosen, id, sized, files !== null))
  }

  private send(paired: Paired, manifest: Manifest) {
    if (
      manifest.instances.some(site => !this.deps.allowed(site.origin)) ||
      manifest.accounts.some(a => !this.deps.allowed(a.origin))
    )
      return this.fail('unavailable')
    this.manifest = manifest
    saveManifest(this.deps.store, toBase64Url(encodeFrame(manifest)))
    const deps: SenderDeps = {
      ...this.deps.sender(paired),
      // The site's relay passes a set number of bytes; a direct connection has no limit.
      room: () =>
        this.link?.isDirect || this.limit === null
          ? null
          : Math.max(0, this.limit - (this.link?.sent ?? 0)),
    }
    this.sender = new Sender(this.link as MoveLink, manifest, deps, this.deps.time, () =>
      this.flowChanged()
    )
    this.step = 'moving'
    void this.sender.start()
    this.changed()
  }

  // The new device: changes its answer before accepting.
  setPlan(plan: Plan['accounts']) {
    this.plan = plan
    this.changed()
  }

  accept() {
    const decided = this.decided
    if (!decided || !this.plan) return
    this.decided = null
    this.step = 'moving'
    for (const site of this.manifest?.instances ?? [])
      if (site.guest && this.deps.allowed(site.origin)) this.deps.addGuestSite?.(site)
    decided(
      this.plan.map(a =>
        this.deps.allowed(a.origin)
          ? a
          : {
              ...a,
              signIn: false,
              settings: false,
              identities: [],
              refused: NOT_ALLOWED,
            }
      )
    )
    this.changed()
  }

  pause() {
    ;(this.sender ?? this.receiver)?.pause()
  }

  resume() {
    ;(this.sender ?? this.receiver)?.resume()
  }

  // The page came back to the front.
  wake() {
    this.link?.wake()
  }

  async cancel() {
    if (this.ended) return
    this.decided?.(null)
    this.decided = null
    await (this.sender ?? this.receiver)?.cancel('Cancelled')
    this.fail('cancelled')
  }

  replaceCode() {
    if (this.step === 'code') this.fail('cancelled')
  }

  // The device cannot run the pairing (its crypto module did not load).
  unavailable(detail: string) {
    this.fail('error', detail)
  }

  private releasing: (() => void) | null = null

  // The screen that shows this move is up (again).
  retain() {
    this.releasing?.()
    this.releasing = null
  }

  // The screen closed. The connection and the flow stop here shortly, unless the screen comes
  // back first; a paired move stays saved for the tab and `restore` picks it up.
  release() {
    this.releasing ??= this.deps.time.after(RELEASE_MS, () => {
      this.releasing = null
      if (this.ended) return
      this.ended = true
      this.decided?.(null)
      this.decided = null
      ;(this.sender ?? this.receiver)?.detach()
      this.link?.close()
    })
  }

  // Whether closing the dialog would stop something.
  get busy() {
    return !this.ended && this.step !== 'done' && this.step !== 'enter' && this.link !== null
  }

  allowedChoices() {
    return this.deps.allowed
  }
}
