// The frame keys of a call whose links have none of their own: a P2P call through a media server,
// and every link of a call without encrypted DM keys (rtc.ts). Each participant draws its own
// sending secret, sends it to every other participant (over their pairwise P2P session, `gvkey`,
// or in the call's signals, `fk`), and draws a new one whenever someone joins or leaves, so a
// newcomer can't open what came before and a leaver can't open what comes after. Every sender transform seals under its own key, derived
// from the secret and the transform's instance, so no key and counter pair ever repeats.
//
// Key ids: `index * 256 + generation % 256`. The index is a random 22-bit number the participant
// draws for the call; the generation counts its secrets. Ids stay below 2^30, four varint bytes.
import { loaded, ready } from '../crypto/load'
import { hkdfExpand } from '../crypto/kdf'
import { cat, lp } from '../e2ee/bytes'
import { FRAME_KEY_GRACE_MS, SWITCH_DELAY_MS } from '../e2ee/frame_keys'
import type { Clock } from '../p2p/session'
import {
  INSTANCE_BYTES,
  instanceTag,
  newInstance,
  type FrameKey,
  type FrameKeys,
  type SenderKeys,
} from './keys'

export const P2P_SECRET_BYTES = 32
export const P2P_KEY_ID_MAX = 2 ** 30
const INDEX_MAX = 2 ** 22
// The secrets kept per participant, the sender transforms kept per call (unless the call says),
// the keys derived for receivers, and the spare sender keys made ahead so a new transform starts
// at once.
const PEER_IDS_MAX = 4
const SENDERS_MAX = 8
// A publisher can have four mesh slots and four relay senders, plus reconnects.
// A full budget cannot evict an existing key and reset its replay window.
const INSTANCES_PER_SECRET = 64
// A join guards its microphone, camera, screen and screen audio senders at once.
const SPARES = 4

export const p2pKeyId = (index: number, generation: number) => index * 256 + (generation % 256)

export const isP2pKeyId = (id: unknown): id is number =>
  typeof id === 'number' && Number.isSafeInteger(id) && id >= 0 && id < P2P_KEY_ID_MAX

const frameKeyOf = (secret: Uint8Array, instance: Uint8Array): Promise<CryptoKey> => {
  // A guest can enter an embedded call before any account has loaded the crypto module.
  if (!loaded()) return ready().then(() => frameKeyOf(secret, instance))
  return crypto.subtle.importKey(
    'raw',
    new Uint8Array(hkdfExpand('sha256', secret, cat(lp('rchat p2p frame v1'), instance), 16)),
    'AES-GCM',
    false,
    ['encrypt', 'decrypt']
  )
}

// What `gvkey` carries: this device's sending secret and its id.
export interface OwnKey {
  id: number
  k: Uint8Array
}

interface Spare {
  generation: number
  instance: Uint8Array
  key: CryptoKey
}

interface Live {
  key: FrameKey
  cbs: Set<() => void>
}

interface Held {
  secret: Uint8Array
  // Once a newer secret of the participant arrived, frames under this one open until then.
  until: number | null
  timer: unknown
  derived: Map<string, CryptoKey | null>
}

export class P2pFrameKeys implements FrameKeys {
  private readonly index: number
  private generation = 0
  private secret: Uint8Array
  private spares: Spare[] = []
  private filling: Promise<void> | null = null
  private senders = new Set<Live>()
  private rotation: Promise<OwnKey> | null = null
  private switchTimer: unknown = null
  private peers = new Map<string, Map<number, Held>>()
  private cbs = new Set<(who?: string) => void>()
  private ended = false

  // `sendersMax`: the sender transforms the call keeps switching to each new secret.
  constructor(
    private readonly clock: Clock,
    private readonly sendersMax = SENDERS_MAX
  ) {
    this.index = crypto.getRandomValues(new Uint32Array(1))[0] % INDEX_MAX
    this.secret = crypto.getRandomValues(new Uint8Array(P2P_SECRET_BYTES))
  }

  private id() {
    return p2pKeyId(this.index, this.generation)
  }

  // The secret to send to the call's participants now.
  own(): OwnKey {
    return { id: this.id(), k: this.secret }
  }

  // Resolves once `n` sender transforms can start at once.
  ready(n = SPARES): Promise<void> {
    this.want = Math.max(this.want, n)
    if (this.spares.length >= n) return Promise.resolve()
    const run = (): Promise<void> =>
      (this.filling ??= this.fill().finally(() => (this.filling = null))).then(() =>
        this.spares.length >= n || this.ended ? undefined : run()
      )
    return run()
  }

  private want = SPARES

  private async fill() {
    while (!this.ended && this.spares.length < this.want) {
      const generation = this.generation
      const secret = this.secret
      const instance = newInstance()
      const key = await frameKeyOf(secret, instance)
      if (!this.ended && generation === this.generation)
        this.spares.push({ generation, instance, key })
    }
  }

  // One sender transform's keys, whatever its source: a fresh instance, sealed under the current
  // secret, switched to each new secret once the others had time to get it.
  forSender: FrameKeys['forSender'] = () => {
    const spare = this.spares.find(s => s.generation === this.generation)
    if (!spare || this.ended) throw new Error('Frame keys are not ready')
    if (this.senders.size >= this.sendersMax) throw new Error('Too many active media senders')
    this.spares = this.spares.filter(s => s !== spare)
    const live: Live = {
      key: { id: this.id(), instance: spare.instance, key: spare.key },
      cbs: new Set(),
    }
    this.senders.add(live)
    void this.ready().catch(() => {})
    return {
      current: () => live.key,
      onRotate: cb => {
        live.cbs.add(cb)
        return () => live.cbs.delete(cb)
      },
      release: () => {
        this.senders.delete(live)
        live.cbs.clear()
      },
    }
  }

  // The keys of `n` sender transforms at once, taken together once they are ready.
  async take(n: number): Promise<SenderKeys[]> {
    if (!Number.isInteger(n) || n < 0 || n > this.sendersMax) throw new Error('Bad sender count')
    for (;;) {
      await this.ready(n)
      if (this.ended) throw new Error('The call ended')
      if (this.senders.size + n > this.sendersMax) throw new Error('Too many active media senders')
      if (this.spares.filter(s => s.generation === this.generation).length >= n)
        return Array.from({ length: n }, () => this.forSender('audio'))
    }
  }

  // Draws a new secret. New transforms use it at once; running ones after SWITCH_DELAY_MS, once
  // the secret reached the others.
  rotate(): Promise<OwnKey> {
    const run = async (): Promise<OwnKey> => {
      const secret = crypto.getRandomValues(new Uint8Array(P2P_SECRET_BYTES))
      const spares = await Promise.all(
        Array.from({ length: this.want }, async () => {
          const instance = newInstance()
          return { instance, key: await frameKeyOf(secret, instance) }
        })
      )
      // Every running transform, also one that started while this ran, gets its key.
      const keys = new Map<Live, CryptoKey>()
      for (;;) {
        const missing = [...this.senders].filter(l => !keys.has(l))
        if (!missing.length) break
        const made = await Promise.all(missing.map(l => frameKeyOf(secret, l.key.instance)))
        missing.forEach((l, i) => keys.set(l, made[i]))
      }
      if (this.ended) throw new Error('The call ended')
      this.generation += 1
      this.secret = secret
      const generation = this.generation
      this.spares = spares.map(s => ({ ...s, generation }))
      const id = this.id()
      this.clock.clear(this.switchTimer)
      this.switchTimer = this.clock.set(() => {
        this.switchTimer = null
        for (const [l, key] of keys) {
          if (!this.senders.has(l)) continue
          l.key = { id, instance: l.key.instance, key }
          for (const cb of l.cbs) cb()
        }
      }, SWITCH_DELAY_MS)
      return this.own()
    }
    const next = (this.rotation ?? Promise.resolve(this.own())).then(run, run)
    this.rotation = next
    return next
  }

  // A participant's secret, as its `gvkey` said. Its earlier secrets open frames for a short
  // while longer.
  add(who: string, id: number, k: Uint8Array): boolean {
    if (this.ended || !isP2pKeyId(id) || k.length !== P2P_SECRET_BYTES) return false
    const ids = this.peers.get(who) ?? new Map<number, Held>()
    const had = ids.get(id)
    if (had && had.secret.every((b, i) => b === k[i])) return true
    if (had) this.forget(ids, id)
    const until = this.clock.now() + FRAME_KEY_GRACE_MS
    for (const [prior, held] of ids) {
      if (held.until !== null) continue
      held.until = until
      // A worker already holding the old key will not ask for it again. Wake
      // its receivers at expiry so cached keys get withdrawn there too.
      held.timer = this.clock.set(() => {
        if (ids.get(prior) !== held) return
        this.forget(ids, prior)
        this.changed(who)
      }, FRAME_KEY_GRACE_MS)
    }
    ids.set(id, { secret: new Uint8Array(k), until: null, timer: null, derived: new Map() })
    while (ids.size > PEER_IDS_MAX) this.forget(ids, ids.keys().next().value!)
    this.peers.set(who, ids)
    this.changed(who)
    return true
  }

  private forget(ids: Map<number, Held>, id: number) {
    const held = ids.get(id)
    if (!held) return
    if (held.timer !== null) this.clock.clear(held.timer)
    held.derived.clear()
    held.secret.fill(0)
    ids.delete(id)
  }

  // A participant left: nothing of theirs opens from now on.
  drop(who: string) {
    const ids = this.peers.get(who)
    if (!ids) return
    for (const id of ids.keys()) this.forget(ids, id)
    this.peers.delete(who)
    this.changed(who)
  }

  private holder(id: number): string | null {
    let found: string | null = null
    for (const [who, ids] of this.peers)
      if (ids.has(id)) {
        if (found !== null) return null
        found = who
      }
    return found
  }

  private keyOf(who: string, id: number, instance: Uint8Array): CryptoKey | null {
    const held = this.peers.get(who)?.get(id)
    if (!held || (held.until !== null && held.until <= this.clock.now())) return null
    if (instance.length !== INSTANCE_BYTES) return null
    const tag = instanceTag(id, instance)
    const { derived } = held
    const got = derived.get(tag)
    if (got !== undefined) return got
    if (derived.size >= INSTANCES_PER_SECRET) return null
    derived.set(tag, null)
    void frameKeyOf(held.secret, instance).then(
      key => {
        if (this.peers.get(who)?.get(id) !== held) return
        derived.set(tag, key)
        this.changed(who)
      },
      () => {
        derived.delete(tag)
      }
    )
    return null
  }

  // The key of a frame from whichever participant holds `id` (null while it is derived, then
  // onRotate fires).
  get(id: number, instance: Uint8Array): CryptoKey | null {
    const who = this.holder(id)
    return who === null ? null : this.keyOf(who, id, instance)
  }

  // Frames that only `who()` (resolved at each frame) may have sealed.
  of(who: () => string | null): FrameKeys {
    return {
      forSender: () => {
        throw new Error('A receiver has no sender keys')
      },
      get: (id, instance) => {
        const w = who()
        return w === null ? null : this.keyOf(w, id, instance)
      },
      onRotate: cb =>
        this.onRotate(changed => {
          if (changed === undefined || changed === who()) cb()
        }),
    }
  }

  onRotate(cb: (who?: string) => void): () => void {
    this.cbs.add(cb)
    return () => this.cbs.delete(cb)
  }

  // A participant's secret arrived or was dropped, or a key was derived: receivers ask again.
  changed(who?: string) {
    for (const cb of this.cbs) cb(who)
  }

  dispose() {
    this.ended = true
    this.clock.clear(this.switchTimer)
    this.switchTimer = null
    for (const ids of this.peers.values()) for (const id of ids.keys()) this.forget(ids, id)
    this.peers.clear()
    this.spares = []
    this.senders.clear()
    this.changed()
    this.cbs.clear()
  }
}
