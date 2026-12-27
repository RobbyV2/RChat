import type { P2pStore } from '../db'
import type { MixedBridge } from '../../letters/mixed_auth'
import type { P2pNode } from '../node'
import { RateWindow } from '../rate'
import type { Clock, Session } from '../session'
import { malformed } from '../strike'
import { fieldFor, isId, type Destination } from './objects'
import {
  acknowledge,
  carriedPath,
  heldPath,
  isContact,
  LIFETIME,
  threads,
  type DeliveryJob,
} from './store'
import { pushes, receiver, type Delivery } from './frames'

interface Callbacks {
  current: () => boolean
  changed: () => void
  receive: (delivery: Delivery, current: () => boolean) => Promise<void>
}

function permitted(path: Delivery['path'], job: DeliveryJob) {
  const m = path.at(-1)!
  const salt = path[0].core.salt
  if (m.cid !== job.cid || m.id !== job.id || fieldFor(m, salt, job.peer) !== job.via) return false
  if (job.carrier) return !job.pass && m.from === job.carrier
  return job.pass
    ? !path[0].snapshots?.length && job.via !== 'bcc' && fieldFor(m, salt, job.owner) !== 'bcc'
    : m.from === job.owner
}

// A pass never creates a contact, shares a contact card or reveals a blind copy.
export function carryTo(node: P2pNode, d: Delivery): Destination[] {
  if (d.via === 'bcc' || d.path[0].snapshots?.length) return []
  const m = d.path.at(-1)!
  const salt = d.path[0].core.salt
  return node.contactList().flatMap(c => {
    if (!isContact(c) || c.ik === d.source || c.ik === m.from) return []
    const via = fieldFor(m, salt, c.ik)
    return via === 'bcc' ? [] : [{ peer: c.ik, via }]
  })
}

export class PeerOutbox {
  private active = new Map<Session, { id: string; retry: unknown; pushed: boolean }>()
  private flushing = new Set<Session>()
  private again = new Set<Session>()
  private closed = false
  private timers = new Map<Session, () => void>()

  constructor(
    private node: P2pNode,
    private store: P2pStore,
    private callbacks: Callbacks,
    private clock: Clock,
    private limit: number,
    private bridge?: MixedBridge
  ) {
    node.use({
      attach: s => this.attach(s),
      ready: s => {
        this.flush(s)
        void this.fetchRequests(s).catch(() => {})
      },
    })
  }

  private now() {
    return Math.floor(this.clock.now() / 1000)
  }

  private valid(s: Session, owner: string) {
    return (
      !this.closed &&
      !this.store.closed &&
      this.callbacks.current() &&
      this.node.ik === owner &&
      !this.node.moved &&
      s.state === 'ready' &&
      !!s.remote &&
      isContact(this.node.contact(s.remote.ik))
    )
  }

  private async fetchRequests(s: Session) {
    const owner = this.node.ik
    if (!this.valid(s, owner)) return
    for (const { request } of await threads(this.store.db, owner)) {
      if (request?.accepted && request.source === s.remote?.ik && this.valid(s, owner))
        await s.send({ t: 'letter_want', ids: [request.id] })
    }
  }

  request(source: string, id: string) {
    for (const s of this.node.readySessions(source))
      if (this.valid(s, this.node.ik)) void s.send({ t: 'letter_want', ids: [id] }).catch(() => {})
  }

  kick(destinations: Destination[]) {
    for (const { peer } of destinations)
      for (const s of this.node.readySessions(peer)) this.flush(s)
    this.node.schedule(true)
  }

  private cancel(s: Session) {
    const job = this.active.get(s)
    if (job) this.clock.clear(job.retry)
    this.active.delete(s)
  }

  // Announce only a pending id addressed to this peer. A peer always requests
  // the complete path, even for a duplicate. It never lists which copies it has.
  private flush(s: Session) {
    const owner = this.node.ik
    if (!this.valid(s, owner) || this.active.has(s)) return
    if (this.flushing.has(s)) {
      this.again.add(s)
      return
    }
    this.flushing.add(s)
    void this.offer(s, owner)
      .catch(() => {})
      .finally(() => {
        this.flushing.delete(s)
        if (this.again.delete(s)) this.flush(s)
      })
  }

  private authorized(job: DeliveryJob) {
    return (
      !job.carrier ||
      (!job.pass &&
        !!this.node.binding &&
        job.carrier === this.bridge?.author &&
        job.carrier === this.node.badge?.sub)
    )
  }

  private async offer(s: Session, owner: string) {
    const peer = s.remote!.ik
    const rows = await this.store.db.getAllFromIndex('letters_outbox', 'peer', [
      owner,
      peer,
      'waiting',
    ])
    for (const job of rows.sort((a, b) => a.created - b.created)) {
      if (!this.valid(s, owner)) return
      if (job.created + LIFETIME <= this.now()) {
        await acknowledge(this.store.db, owner, job.id, peer, 'expired')
        this.callbacks.changed()
        continue
      }
      if (!this.authorized(job)) continue
      // An old client ignores this message. A transient storage failure can
      // also leave an otherwise healthy session open without an acknowledgement.
      const retry = this.clock.set(() => {
        this.active.delete(s)
        this.flush(s)
      }, 60_000)
      this.active.set(s, { id: job.id, retry, pushed: false })
      await s.send({ t: 'letter_have', digest: [job.id] })
      return
    }
  }

  private async send(s: Session, owner: string, id: string, sent: RateWindow) {
    const peer = s.remote!.ik
    const job = await this.store.db.get('letters_outbox', [owner, id, peer])
    if (
      !job ||
      job.created + LIFETIME <= this.now() ||
      (job.status !== 'sent' && (job.status !== 'waiting' || this.active.get(s)?.id !== id))
    )
      return
    const path = job.carrier
      ? await carriedPath(this.store.db, job)
      : await heldPath(this.store.db, owner, id)
    if (!path || !permitted(path, job)) return
    const token = job.carrier ? this.node.binding : undefined
    if (!this.authorized(job)) return
    const now = this.clock.now()
    const frames = [...pushes(path, job, token ?? undefined)]
    const count = frames.reduce(
      (n, { bundle }) =>
        n + bundle.objects.length + ('snapshots' in bundle ? (bundle.snapshots?.length ?? 0) : 0),
      0
    )
    if (sent.count(now) + count > sent.limit) return
    sent.note(now, count)
    for (const frame of frames) {
      if (
        !this.valid(s, owner) ||
        job.created + LIFETIME <= this.now() ||
        (token && token !== this.node.binding)
      )
        return
      await s.send(frame)
      // Receipt of an offer alone must never mark a transfer complete.
      const active = this.active.get(s)
      if (!frame.bundle.more && active?.id === id) active.pushed = true
      if (frame.bundle.more)
        await new Promise<void>(resolve => {
          const done = () => {
            this.clock.clear(timer)
            this.timers.delete(s)
            resolve()
          }
          const timer = this.clock.set(done, 500)
          this.timers.set(s, done)
        })
    }
  }

  private attach(s: Session) {
    const owner = this.node.ik
    const read = receiver(this.node, this.clock, this.limit, this.bridge)
    const sent = new RateWindow(60_000, this.limit)
    const valid = () => this.valid(s, owner)
    s.onClose(() => {
      this.timers.get(s)?.()
      this.cancel(s)
    })
    s.on('letter_have', async m => {
      if (!valid()) return
      if (!Array.isArray(m.digest) || m.digest.length !== 1 || !isId(m.digest[0]))
        throw malformed('letter_have')
      await s.send({ t: 'letter_want', ids: m.digest })
    })
    s.on('letter_want', async m => {
      if (!valid()) return
      if (!Array.isArray(m.ids) || m.ids.length !== 1 || !isId(m.ids[0]))
        throw malformed('letter_want')
      await this.send(s, owner, m.ids[0], sent)
    })
    s.on('letter_push', async m => {
      if (!valid()) return
      const delivery = await read(m, s)
      if (!valid() || delivery === null) return
      if (typeof delivery === 'string')
        return s.send({ t: 'letter_ack', ids: [delivery], unsupported: true })
      await this.callbacks.receive(delivery, valid)
      if (valid()) {
        s.useful()
        await s.send({ t: 'letter_ack', ids: [delivery.path.at(-1)!.id] })
      }
    })
    s.on('letter_ack', async m => {
      if (!valid()) return
      if (
        !Array.isArray(m.ids) ||
        m.ids.length !== 1 ||
        !isId(m.ids[0]) ||
        (m.unsupported !== undefined && typeof m.unsupported !== 'boolean')
      )
        throw malformed('letter_ack')
      const id = m.ids[0]
      const active = this.active.get(s)
      if (active?.id !== id || !active.pushed) return
      await acknowledge(
        this.store.db,
        owner,
        id,
        s.remote!.ik,
        m.unsupported ? 'unsupported' : 'sent'
      )
      this.cancel(s)
      this.callbacks.changed()
      this.flush(s)
    })
  }

  stop() {
    this.closed = true
    for (const done of this.timers.values()) done()
    for (const s of this.active.keys()) this.cancel(s)
    this.again.clear()
  }
}
