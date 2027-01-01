import { toHex } from '../bytes'
import { scopeOf } from '../e2ee/mls_client'
import { openStore, type E2eeDb } from '../e2ee/storage'
import { meshBudget, nodeRate, TOO_LONG, type MeshLink, type MeshNode } from '../mesh'
import type { Observation } from '../mesh_serial/config'
import type { PeerRadio, PeerTransmission } from '../mesh_serial/peer'
import { utf8 } from '../p2p/canonical'
import { digestHex } from '../sha256'
import { openWakuMesh, type WakuMesh } from '../waku'
import type { PeerScope } from './access'
import { clearKeys, exchange, type DayKeys } from './exchange'
import { remember, reserve } from './ledger'
import { openText, type PeerRules } from './rules'

export interface PeerLine {
  hash: string
  minute: number
  text: string
  mine: boolean
}

const opaque = (name: string) => digestHex(utf8(name))
const stopped = () => new Error('Mesh stopped. Connect again.')
// Leave room for radio traffic alongside a full 100-frame Waku poll.
const MAX_PENDING = 128

// Only a live room may issue a one-shot request. No public factory accepts
// arbitrary bytes, an encoder or an object pretending to be a peer room.
const approvals = new WeakMap<
  PeerTransmission,
  (fresh: Observation, signal: AbortSignal) => Promise<Uint8Array>
>()
export function consumeText(request: PeerTransmission, fresh: Observation, signal: AbortSignal) {
  const seal = approvals.get(request)
  approvals.delete(request)
  if (!seal) throw new Error('No pending mesh message.')
  return seal(fresh, signal)
}

export class PeerRoom {
  private listening?: { stop: AbortController; done: Promise<void> }
  private readonly pending = new Map<string, () => Promise<void>>()
  private sending = false
  private relay?: WakuMesh
  private relayStop?: AbortController
  private readonly end = new AbortController()
  private readonly signal: AbortSignal
  private readonly cleanups: (() => void)[] = []
  private nextAt = 0
  private sent?: PeerLine
  private constructor(
    private readonly scope: PeerScope,
    private readonly node: MeshNode,
    private readonly radio: PeerRadio,
    readonly rules: PeerRules,
    private readonly keys: DayKeys[],
    private readonly db: E2eeDb,
    parent: AbortSignal,
    private readonly display: (line: PeerLine) => void,
    private readonly ended: (reason: string) => void
  ) {
    this.signal = AbortSignal.any([parent, scope.mark, this.end.signal])
    const { app } = scope
    const check = () => {
      if (!scope.current() || !this.today()) this.close()
    }
    this.cleanups.push(
      app.useP2p.subscribe(check),
      app.owner.store.subscribe(check),
      app.owner.identities.subscribe(check),
      app.owner.time.every(60_000, check)
    )
    this.signal.addEventListener('abort', () => this.close(), { once: true })
  }

  static async start(
    scope: PeerScope,
    rules: PeerRules,
    link: MeshLink,
    node: MeshNode,
    signal: AbortSignal,
    display: (line: PeerLine) => void,
    ended: (reason: string) => void
  ) {
    if (!link.peer || !navigator.locks)
      throw new Error('Mesh needs a supported node and device storage.')
    const { owner } = scope.app
    const username = owner.store.getState().me?.username
    if (!username) throw stopped()
    nodeRate(rules, node)
    const fresh = await link.setup(node.number, { addRchatChannel: true, okToMqtt: false }, signal)
    nodeRate(rules, fresh)
    if (fresh.number !== node.number || fresh.preset !== node.preset || fresh.link !== node.link)
      throw stopped()
    const keys = await exchange(scope, rules, signal)
    let db: E2eeDb | undefined
    try {
      db = await openStore(scopeOf(owner.conn.origin, username))
      signal.throwIfAborted()
      scope.check()
      const room = new PeerRoom(scope, fresh, link.peer, rules, keys, db, signal, display, ended)
      room.listen()
      return room
    } catch (error) {
      db?.close()
      clearKeys(keys)
      throw error
    }
  }

  close(reason = 'Mesh access changed. Connect again.') {
    if (this.end.signal.aborted) return
    this.end.abort()
    this.pending.clear()
    this.stopRelay()
    for (const fn of this.cleanups) fn()
    this.db.close()
    clearKeys(this.keys)
    this.ended(reason)
  }

  private seconds() {
    return Math.floor(this.scope.app.owner.time.now() / 1000)
  }

  private today() {
    const day = this.rules.mesh_peer_day(this.seconds())
    return this.keys.find(k => k.day === day)
  }

  private checkSend(fresh: Observation) {
    this.signal.throwIfAborted()
    if (
      !this.sending ||
      !this.scope.check().send ||
      !fresh.txEnabled ||
      fresh.mqtt ||
      !Number.isInteger(fresh.index) ||
      fresh.index < 1 ||
      fresh.index > 7 ||
      fresh.node.isLicensed !== false ||
      fresh.node.number !== this.node.number ||
      fresh.node.preset !== this.node.preset ||
      fresh.node.link !== this.node.link
    )
      throw new Error('This node cannot send in this conversation.')
  }

  // Called by the transport only once it has read back the configuration.
  private async seal(text: string, fresh: Observation, signal: AbortSignal) {
    this.checkSend(fresh)
    const { app, node, target } = this.scope
    const lock = 'rchat-mesh:' + opaque(JSON.stringify([app.owner.keys.exactAccount(), node.dk]))
    return navigator.locks.request(lock, { signal }, async () => {
      const grant = await this.scope.ready()
      if (
        target.ch &&
        grant.slow &&
        (await app.servers?.roles.slowLeft(target.room, target.ch)) !== 0
      )
        throw new Error('Slow mode is on in this channel.')
      this.checkSend(fresh)
      signal.throwIfAborted()
      const now = this.seconds()
      const keys = this.today()
      if (!keys) throw stopped()
      const rate = nodeRate(this.rules, fresh.node)
      const { counter, previous } = await reserve(this.db, {
        key: toHex(keys.own.id()),
        node: opaque(String(this.node.number)),
        device: opaque(node.dk),
        space: opaque(grant.scope),
        now,
        rate,
        slow: grant.slow,
      })
      // A lost lock, rejected seal or failed radio write still spends the counter.
      this.nextAt = (now + Math.max(rate, grant.slow)) * 1000
      signal.throwIfAborted()
      this.checkSend(fresh)
      if (keys !== this.today()) throw stopped()
      const frame = keys.own.seal_reserved(
        text,
        counter,
        previous,
        now,
        rate,
        this.sending && grant.send,
        fresh.node.isLicensed !== false
      )
      const opened = frame && openText(keys.own, frame, now)
      if (!frame || !opened || opened.counter !== counter) throw stopped()
      this.sent = { text: opened.text, hash: opened.hash, minute: opened.minute, mine: true }
      return frame
    })
  }

  async send(text: string) {
    this.signal.throwIfAborted()
    if (this.sending || !this.scope.check().send) throw stopped()
    if (!meshBudget(this.rules, text, null).fits) throw new Error(TOO_LONG)
    const left = this.nextAt - this.scope.app.owner.time.now()
    if (left > 0) throw new Error('Next mesh message in ' + Math.ceil(left / 1000) + ' s')
    this.sending = true
    const token = Object.freeze({}) as PeerTransmission
    try {
      this.listening?.stop.abort()
      await this.listening?.done
      this.signal.throwIfAborted()
      approvals.set(token, async (fresh, signal) => {
        const until = AbortSignal.any([this.signal, signal])
        const frame = await this.seal(text, fresh, until)
        until.throwIfAborted()
        this.checkSend(fresh)
        return frame
      })
      await this.radio.send(token, this.signal)
      this.signal.throwIfAborted()
      this.scope.check()
      if (!this.sent) throw stopped()
      this.display(this.sent)
      return this.nextAt
    } finally {
      approvals.delete(token)
      this.sent = undefined
      this.sending = false
      if (!this.signal.aborted) this.listen()
    }
  }

  private listen() {
    const stop = new AbortController()
    const signal = AbortSignal.any([stop.signal, this.signal])
    const done = this.radio
      .listen(frame => this.receive(frame, true), signal)
      .catch(() => {})
      .then(() => {
        if (!signal.aborted) this.close('The node disconnected. Connect again.')
      })
    this.listening = { stop, done }
  }

  private opened(frame: Uint8Array) {
    if (this.signal.aborted || !this.scope.current()?.receive) return null
    const today = this.today()
    if (!today) return null
    const now = this.seconds()
    for (const keys of this.keys) {
      if (keys.day > today.day) continue
      const message = openText(keys.peer, frame, now)
      if (message) return { ...message, topic: keys.peer.topic(), today: today.day }
    }
    return null
  }

  private receive(bytes: Uint8Array, radio: boolean) {
    if (bytes.length > 219) return
    const frame = bytes.slice()
    const message = this.opened(frame)
    if (!message || this.pending.has(message.hash)) return
    if (this.pending.size >= MAX_PENDING) {
      this.close('Too many incoming mesh messages. Some messages were missed. Connect again.')
      return
    }
    const { text, topic: _, today, ...receipt } = message
    const relay = radio ? this.relay : undefined
    this.pending.set(receipt.hash, async () => {
      if (this.signal.aborted || !this.scope.current()?.receive) return
      const accepted = await remember(this.db, receipt, today)
      if (!accepted || this.signal.aborted || !this.scope.current()?.receive) return
      this.display({ hash: receipt.hash, minute: receipt.minute, text, mine: false })
      if (relay && relay === this.relay) void relay.publish(frame)
    })
    // The active write stays in the map until it finishes, including during display.
    if (this.pending.size === 1) void this.drain()
  }

  private async drain() {
    try {
      for (const [hash, receive] of this.pending) {
        await receive()
        this.pending.delete(hash)
      }
    } catch {
      this.close('Mesh receipt storage is unavailable.')
    }
  }

  stopRelay() {
    this.relayStop?.abort()
    this.relay?.close()
    this.relayStop = undefined
    this.relay = undefined
  }

  async startRelay() {
    this.signal.throwIfAborted()
    const today = this.today()
    if (!today || !this.scope.check().receive) throw stopped()
    this.stopRelay()
    this.relayStop = new AbortController()
    const signal = AbortSignal.any([this.relayStop.signal, this.signal])
    const relay = await openWakuMesh({
      account: this.scope.app.owner,
      relay: true,
      signal,
      topics: this.keys.filter(k => k.day <= today.day).map(k => k.peer.topic()),
      accepts: frame => this.opened(frame)?.topic,
      receive: frame => this.receive(frame, false),
    })
    if (!relay || signal.aborted || !this.scope.current()?.receive) {
      relay?.close()
      throw new Error('No approved private Waku provider is available.')
    }
    this.relay = relay
  }
}
