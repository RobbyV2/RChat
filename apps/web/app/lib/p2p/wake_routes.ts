// Signed, content-free wake requests. A destination is learned only inside an authenticated
// peer session and identifies the recipient's site, without sharing a browser endpoint.
import { peerWakeEndpoint } from '../api/public'
import type { AccountSession } from '../client/session'
import { normalizeOrigin, remoteAllowed } from '../instances'
import { devicePush, watchPushLocal } from '../push_device'
import { b64u, bytesOf, randomBytes } from './canonical'
import { isKeyId, signTagged, verifyTagged } from './keys'
import type { P2pStore } from './db'
import type { P2pNode } from './node'
import type { Session } from './session'
import { flushWakeRemoval, markWakeRemoval, saveWakeReceipt, withWakeLock } from './wake_receipts'

const ACCEPT = 'rchat-push-accept1\0',
  NUDGE = 'rchat-push-wake1\0',
  ADVERTISE = 'rchat-push-route1\0'
const supportsWakes = (features: object | undefined) =>
  !!features && 'peer_wakes' in features && features.peer_wakes === true
const SLOT = 'peer_wake_route:'
const LIFE = 28 * 86400
const handle = (value: string) => {
  const bytes = bytesOf(value, 32)
  return bytes !== null && b64u(bytes) === value
}

export interface PeerRoute {
  v: 1
  ik: string
  origin: string
  api_path?: string
  site: string
  target: string
  until: number
  proof: string
}
type Permit = Omit<PeerRoute, 'proof'>
type Enrollment = {
  ik: string
  account: string
  site: string
  senders: string[]
  append_to?: number
  ts: number
  proof: string
}
type Nudge = {
  sender: string
  site: string
  target: string
  ts: number
  nonce: string
  proof: string
}

function permit(route: PeerRoute): Permit {
  return {
    v: 1,
    ik: route.ik,
    origin: route.origin,
    ...(route.api_path === undefined ? {} : { api_path: route.api_path }),
    site: route.site,
    target: route.target,
    until: route.until,
  }
}
export function readPeerRoute(
  raw: unknown,
  ik: string,
  home: string,
  now: number
): PeerRoute | null {
  if (!raw || typeof raw !== 'object') return null
  const r = raw as Partial<PeerRoute>
  if (
    r.v !== 1 ||
    r.ik !== ik ||
    !isKeyId(ik) ||
    typeof r.origin !== 'string' ||
    normalizeOrigin(r.origin) !== r.origin ||
    !remoteAllowed(r.origin, home) ||
    (r.api_path !== undefined && typeof r.api_path !== 'string') ||
    !peerWakeEndpoint(r.origin, r.api_path) ||
    typeof r.site !== 'string' ||
    !r.site ||
    r.site.length > 120 ||
    typeof r.target !== 'string' ||
    !handle(r.target) ||
    typeof r.until !== 'number' ||
    !Number.isSafeInteger(r.until) ||
    r.until <= now ||
    r.until > now + LIFE + 300 ||
    typeof r.proof !== 'string'
  )
    return null
  const valid = r as PeerRoute
  return verifyTagged(ik, ADVERTISE, permit(valid), valid.proof)
    ? { ...permit(valid), proof: valid.proof }
    : null
}

export interface WakeRequests {
  enroll(
    device: string,
    req: Enrollment,
    signal: AbortSignal
  ): Promise<{ site: string; target: string }>
  forget(device: string, target: string): Promise<void>
  nudge(origin: string, req: Nudge, signal: AbortSignal, apiPath?: string): Promise<void>
}
interface Active {
  account: string
  device: string
  route: PeerRoute
  senders: Set<string>
}
interface Target {
  site: string
  origin: string
  api_path?: string
  account: string
  device: string
}
export class PeerWakeRoutes {
  private active: Active | null = null
  private agreed = ''
  private busy = false
  private changed = false
  private stop = new AbortController()
  private enrollment = new AbortController()
  private retiring = false
  private retry: (() => void) | undefined
  private dismiss: (() => void) | undefined
  private lastSent = new Map<string, number>()
  private lastRevision = 0
  private listeners: (() => void)[] = []

  constructor(
    private account: AccountSession,
    private node: P2pNode,
    private store: P2pStore,
    private accepted: () => Iterable<string>,
    private requests: WakeRequests,
    private localId = 'main'
  ) {}
  start() {
    this.listeners.push(
      this.account.store.subscribe((next, old) => {
        if (
          next.me !== old.me ||
          next.settings.p2p !== old.settings.p2p ||
          next.instance !== old.instance ||
          next.notifyPrefs.kinds?.p2p_wakes !== old.notifyPrefs.kinds?.p2p_wakes
        )
          this.refresh()
      }),
      this.account.time.every(24 * 3600_000, () => this.refresh()),
      this.node.onChange(() => this.refresh())
    )
    if (typeof globalThis.window?.addEventListener === 'function')
      this.listeners.push(watchPushLocal(() => this.refresh()))
    this.refresh()
  }
  private now() {
    return Math.floor(this.account.time.now() / 1000)
  }

  private current(): Target | null {
    const app = this.account.store.getState()
    const info = app.instance
    if (
      !app.me ||
      !app.token ||
      !info ||
      !supportsWakes(info.features) ||
      !app.settings.p2p ||
      app.notifyPrefs.kinds?.p2p_wakes === false ||
      this.node.moved
    )
      return null
    const device = devicePush.read(this.account.conn.origin, app.me.username)
    if (!device?.enabled || device.removing) return null
    try {
      const api = new URL(info.api_url || '/api', info.public_url)
      const path = api.pathname.replace(/\/+$/, '')
      if (
        api.username ||
        api.password ||
        api.search ||
        api.hash ||
        !remoteAllowed(api.origin, this.account.conn.origin) ||
        !peerWakeEndpoint(api.origin, path)
      )
        return null
      return {
        site: info.id,
        origin: api.origin,
        ...(path === '/api' ? {} : { api_path: path }),
        account: app.me.username,
        device: device.id,
      }
    } catch {
      return null
    }
  }

  refresh() {
    if (this.stop.signal.aborted) return
    this.changed = true
    this.retry?.()
    this.retry = undefined
    if (this.dismiss || this.busy) return
    this.dismiss = this.account.time.after(150, () => {
      this.dismiss = undefined
      void this.update()
    })
  }

  private async update() {
    if (this.busy || this.stop.signal.aborted) return
    this.busy = true
    this.changed = false
    try {
      const to = this.current()
      if (!to) {
        if (this.active) await this.withdraw()
        return
      }
      await this.enroll(to)
    } catch {
      if (!this.stop.signal.aborted && !this.changed)
        this.retry = this.account.time.after(45_000, () => {
          this.retry = undefined
          this.refresh()
        })
    } finally {
      this.busy = false
      if (this.changed) this.refresh()
    }
  }

  private async enroll(to: Target) {
    const peers = [...new Set(this.accepted())].filter(ik => ik !== this.node.ik).sort()
    const digest = JSON.stringify([to, peers])
    const ts = this.now()
    if (this.agreed === digest && this.active && this.active.route.until > ts + 3 * 86400) return
    await withWakeLock(this.account.conn.origin, to.account, this.localId, async () => {
      if (this.stop.signal.aborted || this.retiring) return
      await flushWakeRemoval(this.account, to.account, this.localId, this.requests.forget)
      const pair = this.node.author()
      if (!pair || this.stop.signal.aborted || this.retiring) return
      const senders = peers.filter(isKeyId)
      let previous: number | undefined
      let destination: string | undefined
      // The first page withdraws old acceptances. Later pages compare the signed revision,
      // so a delayed tab cannot put a removed contact back into the active roster.
      for (let at = 0; at < senders.length || at === 0; at += 4096) {
        const revision = Math.max(this.lastRevision + 1, Math.floor(this.account.time.now()))
        this.lastRevision = revision
        const page = senders.slice(at, at + 4096)
        const body = {
          ik: this.node.ik,
          account: to.account,
          site: to.site,
          senders: page,
          ts: revision,
          ...(previous === undefined ? {} : { append_to: previous }),
        }
        const proof = signTagged(pair.ik.sk, ACCEPT, { v: 1, device: to.device, ...body })
        const response = await this.requests.enroll(
          to.device,
          { ...body, proof },
          this.enrollment.signal
        )
        if (
          response.site !== to.site ||
          !handle(response.target) ||
          (destination !== undefined && destination !== response.target)
        )
          return
        if (!destination)
          saveWakeReceipt(
            this.account.conn.origin,
            to.account,
            this.localId,
            to.device,
            response.target,
            ts + LIFE
          )
        if (
          this.retiring ||
          (!this.stop.signal.aborted && JSON.stringify(this.current()) !== JSON.stringify(to))
        ) {
          const known = markWakeRemoval(this.account, to.account, this.localId)
          if (!known.has(to.device + '/' + response.target))
            await this.requests.forget(to.device, response.target)
          await flushWakeRemoval(this.account, to.account, this.localId, this.requests.forget)
          return
        }
        if (this.stop.signal.aborted) return
        destination = response.target
        previous = revision
      }
      if (!destination) return
      const target: Permit = {
        v: 1,
        ik: this.node.ik,
        origin: to.origin,
        ...(to.api_path === undefined ? {} : { api_path: to.api_path }),
        site: to.site,
        target: destination,
        until: ts + LIFE,
      }
      this.active = {
        account: to.account,
        device: to.device,
        route: { ...target, proof: signTagged(pair.ik.sk, ADVERTISE, target) },
        senders: new Set(senders),
      }
      this.agreed = digest
      for (const ik of senders)
        for (const session of this.node.readySessions(ik)) this.ready(session)
    })
  }

  attach(session: Session) {
    session.on('peer_wake_route', async (msg, s) => {
      const ik = s.remote?.ik
      if (!ik || !new Set(this.accepted()).has(ik)) return
      const route = readPeerRoute(msg.route, ik, this.account.conn.origin, this.now())
      if (route)
        await this.store.updateMeta(SLOT + ik, old => {
          const saved = readPeerRoute(old, ik, this.account.conn.origin, this.now())
          return saved && saved.until > route.until ? null : route
        })
    })
  }
  ready(session: Session) {
    const ik = session.remote?.ik
    if (!ik || !this.active?.senders.has(ik) || !this.current()) return
    void session.send({ t: 'peer_wake_route', route: this.active.route }).catch(() => {})
  }
  async notifyRoom(eligible: (advertised: ReadonlySet<string>) => Iterable<string>) {
    if (this.stop.signal.aborted || !this.account.store.getState().settings.p2p) return
    // A room may have many members and no enrolled devices. This key range also sees
    // advertisements received by another tab without opening every member's record.
    const keys = await this.store.db.getAllKeys('meta', IDBKeyRange.bound(SLOT, SLOT + '\uffff'))
    if (keys.length && !this.stop.signal.aborted) {
      const advertised = new Set(keys.map(key => String(key).slice(SLOT.length)))
      await this.notify(eligible(advertised))
    }
  }
  /** A message write has succeeded. Alert delivery can fail independently of that write. */
  async notify(identities: Iterable<string>) {
    if (this.stop.signal.aborted) return
    const app = this.account.store.getState()
    // The accepted peer registered with its own site, which decides whether to deliver.
    if (!app.settings.p2p) return
    const keys = this.node.author()
    if (!keys) return
    const now = this.now()
    const candidates = new Set(identities)
    if (!candidates.size) return
    const accepted = new Set(this.accepted())
    const keysToWake = [...candidates].filter(ik => accepted.has(ik) && ik !== this.node.ik)
    const iter = keysToWake.values()
    const send = async () => {
      for (const ik of iter) {
        if (this.stop.signal.aborted) return
        if ((this.lastSent.get(ik) ?? -Infinity) + 15 > now) continue
        // Reserve before reading storage so concurrent posts cannot send the same wake twice.
        this.lastSent.set(ik, now)
        const route = readPeerRoute(
          await this.store.meta<PeerRoute>(SLOT + ik),
          ik,
          this.account.conn.origin,
          now
        )
        // A live connection to this identity can belong to a different device.
        if (!route || this.stop.signal.aborted) continue
        const req = {
          site: route.site,
          target: route.target,
          sender: this.node.ik,
          ts: this.now(),
          nonce: b64u(randomBytes(16)),
        }
        await this.requests
          .nudge(
            route.origin,
            {
              ...req,
              proof: signTagged(keys.ik.sk, NUDGE, { v: 1, ...req }),
            },
            this.stop.signal,
            route.api_path
          )
          .catch(() => {})
      }
    }
    await Promise.all(Array.from({ length: Math.min(4, keysToWake.length) }, send))
    for (const [ik, at] of this.lastSent) if (at + 60 < now) this.lastSent.delete(ik)
  }
  async withdraw(retire = false) {
    this.retiring ||= retire
    this.agreed = ''
    const previous = this.active
    this.active = null
    const username = previous?.account ?? this.account.store.getState().me?.username
    if (!username) return
    markWakeRemoval(this.account, username, this.localId)
    return withWakeLock(this.account.conn.origin, username, this.localId, async () => {
      const known = markWakeRemoval(this.account, username, this.localId)
      if (previous && !known.has(previous.device + '/' + previous.route.target))
        await this.requests.forget(previous.device, previous.route.target)
      await flushWakeRemoval(this.account, username, this.localId, this.requests.forget)
    })
  }
  dispose() {
    this.dismiss?.()
    this.retry?.()
    // An accepted first enrollment can outlive an in-flight local deletion. Read its reply
    // so we can withdraw the opaque address even after the identity database is gone.
    if (!this.retiring) this.enrollment.abort()
    for (const off of this.listeners.splice(0)) off()
    this.stop.abort()
    this.active = null
    this.lastSent.clear()
  }
}
