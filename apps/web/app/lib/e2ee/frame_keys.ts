// Call keys from the MLS group of a call's audience. The secrets are worked out in the MLS
// worker (engine.ts `callKeys`); the page holds only non-extractable keys. Every sender transform
// draws its own instance, so no key and counter pair repeats whatever starts or stops.
import { expand } from '@noble/hashes/hkdf.js'
import { sha256 } from '@noble/hashes/sha2.js'
import { cat, lp, u32, u8 } from './bytes'
import type { Scope } from './envelope'
import { type FrameKey, type FrameKeys, type FrameSource, type SenderKeys } from '../sfu/keys'
import { time } from '../platform/time'

export const FRAME_KEY_GRACE_MS = 10_000
export const SWITCH_DELAY_MS = 1_000
export const MAX_INSTANCES_PER_SOURCE = 4
export const MAX_INSTANCES_PER_LEAF = 12
export const MAX_NEW_INSTANCES = 8 // per leaf per 10 s
const NEW_INSTANCE_WINDOW_MS = 10_000
export const MAX_HELD_EPOCHS = 3
export const SOURCE: Record<FrameSource, number> = {
  audio: 1,
  camera: 2,
  screen: 3,
  screen_audio: 4,
}
export const MODE_SEQ_LIMIT = 2 ** 31

export const callSecret = (
  callRoot: Uint8Array,
  scope: Scope,
  callId: Uint8Array,
  modeSeq: number
): Uint8Array =>
  expand(sha256, callRoot, cat(lp('rchat sframe v1'), lp(scope), callId, u32(modeSeq)), 32)

export const frameKeyBytes = (
  secret: Uint8Array,
  leaf: number,
  source: number,
  instance: Uint8Array
): Uint8Array<ArrayBuffer> =>
  new Uint8Array(
    expand(sha256, secret, cat(lp('rchat sframe key v2'), u32(leaf), u8(source), instance), 16)
  )

export const frameId = (leaf: number, modeSeq: number, source: number, epoch: number) =>
  leaf * 2 ** 16 + (modeSeq % 2) * 2 ** 15 + source * 2 ** 8 + (epoch % 256)

export const idParts = (id: number) => ({
  leaf: Math.floor(id / 2 ** 16),
  parity: Math.floor(id / 2 ** 15) % 2,
  source: Math.floor(id / 2 ** 8) % 128,
  low: id % 256,
})

// What the worker says about a call's group: its current epoch, this device's leaf, and every
// epoch it can make call keys for, with the device leaves of each and their accounts.
export interface CallEpochs {
  epoch: number
  leaf: number | null
  epochs: { epoch: number; leaves: { leaf: number; username: string }[] }[]
}

export interface CallKeyAsk {
  epoch: number
  modeSeq: number
  leaf: number
  source: number
  instance: Uint8Array
  use: 'encrypt' | 'decrypt'
}

// The worker calls the provider needs.
export interface CallMls {
  callWatch(gid: string, on: boolean): Promise<void>
  callState(gid: string): Promise<CallEpochs | null>
  callKeys(
    gid: string,
    scope: Scope,
    callId: string,
    asks: CallKeyAsk[]
  ): Promise<(CryptoKey | null)[]>
}

export interface CallEnv {
  mls: CallMls
  now?: () => number
  random?: (n: number) => Uint8Array
  // A leaf past the instance bounds, or media under another account's leaf: "Media from NAME
  // can't be verified" for 10 s.
  onUnverified?: (leaf: number) => void
  // The group's epoch changed (a merge or a join); the provider reads its state again.
  onEpoch: (cb: (gid: string) => void) => () => void
}

export interface CallKeys extends FrameKeys {
  // The frames of one account only: what a link with that peer receives.
  from(username: string): FrameKeys
  setModeSeq(n: number, confirmed: boolean): void
  setGroup(group: string): void
  // Resolves once this device has a leaf and sender keys are ready; false while it waits.
  ready(): Promise<boolean>
  dispose(): void
}

interface Sender {
  source: number
  instance: Uint8Array
  key: FrameKey | null
  subs: Set<() => void>
}

interface Held {
  gid: string
  epoch: number
  leaves: Map<number, string>
  until: number | null
}

const hexOf = (b: Uint8Array) => {
  let out = ''
  for (const x of b) out += x.toString(16).padStart(2, '0')
  return out
}
const unhexOf = (h: string) => Uint8Array.from(h.match(/../g) ?? [], x => parseInt(x, 16))
const tagOf = (gid: string, a: CallKeyAsk) =>
  `${gid}:${a.epoch}:${a.modeSeq}:${a.leaf}:${a.source}:${hexOf(a.instance)}:${a.use}`

// Spare sender instances per source, with keys made ahead, so forSender answers at once.
const SPARES = 2

// The FrameKeys of one call in the MLS group `group`: own senders under the sending epoch and
// `mode_seq`, received frames resolved by id and instance among the held epochs.
export function mlsCallKeys(
  call: { scope: Scope; group: string; callId: string; modeSeq: number },
  env: CallEnv
): CallKeys {
  const now = env.now ?? (() => time().now())
  const random = env.random ?? ((n: number) => crypto.getRandomValues(new Uint8Array(n)))
  let disposed = false
  let modeSeq = call.modeSeq
  let previous: { modeSeq: number; until: number | null } | null = null
  let groups = [call.group]
  const leaving = new Map<string, number>()
  let own: { gid: string; epoch: number; leaf: number } | null = null
  const held: Held[] = []
  const keys = new Map<string, CryptoKey | null>()
  const deriving = new Set<string>()
  const senders: Sender[] = []
  const spares = new Map<number, Sender[]>()
  const subs = new Set<() => void>()
  const live = new Map<number, Map<number, string[]>>()
  const taken = new Map<number, number[]>()
  let switchTimer: (() => void) | null = null

  const derive = async (gid: string, asks: CallKeyAsk[]) => {
    const todo = asks.filter(a => !keys.has(tagOf(gid, a)) && !deriving.has(tagOf(gid, a)))
    if (!todo.length) return
    const tags = todo.map(a => tagOf(gid, a))
    tags.forEach(t => deriving.add(t))
    try {
      const out = await env.mls.callKeys(gid, call.scope, call.callId, todo)
      if (!disposed) out.forEach((k, i) => keys.set(tags[i], k))
    } finally {
      tags.forEach(t => deriving.delete(t))
    }
  }

  const sendAsk = (s: Sender, at: NonNullable<typeof own>): CallKeyAsk => ({
    epoch: at.epoch,
    modeSeq,
    leaf: at.leaf,
    source: s.source,
    instance: s.instance,
    use: 'encrypt',
  })

  // Every own sender and spare gets its key under the sending epoch and mode_seq; senders
  // switch only once all keys are made, keeping their instance and counter.
  const sendKeys = async () => {
    const at = own
    if (!at) return
    for (const source of Object.values(SOURCE)) {
      const list = spares.get(source) ?? []
      while (list.length < SPARES)
        list.push({ source, instance: random(12), key: null, subs: new Set() })
      spares.set(source, list)
    }
    const all = [...senders, ...[...spares.values()].flat()]
    await derive(
      at.gid,
      all.map(s => sendAsk(s, at))
    )
    if (disposed || own !== at) return
    const moved: Sender[] = []
    for (const s of all) {
      const key = keys.get(tagOf(at.gid, sendAsk(s, at)))
      if (!key || s.key?.key === key) continue
      s.key = { id: frameId(at.leaf, modeSeq, s.source, at.epoch), instance: s.instance, key }
      moved.push(s)
    }
    for (const s of moved) for (const cb of s.subs) cb()
  }

  const prune = () => {
    const t = now()
    for (let i = held.length - 1; i >= 0; i--) {
      const h = held[i]
      if (h.until !== null && h.until <= t) held.splice(i, 1)
    }
    const past = held.filter(h => h.until !== null).sort((a, b) => (b.until ?? 0) - (a.until ?? 0))
    for (const h of past.slice(MAX_HELD_EPOCHS - 1)) held.splice(held.indexOf(h), 1)
    for (const [g, until] of leaving)
      if (until <= t) {
        groups = groups.filter(x => x !== g)
        leaving.delete(g)
        void env.mls.callWatch(g, false)
      }
  }

  const modes = () => {
    const out = [modeSeq]
    if (previous && (previous.until === null || previous.until > now())) out.push(previous.modeSeq)
    else if (modeSeq + 1 < MODE_SEQ_LIMIT) out.push(modeSeq + 1)
    return out
  }

  // Keys for every (leaf, source, instance) live in the call, made before onRotate.
  const rederive = async () => {
    await Promise.all(
      groups.map(gid =>
        derive(
          gid,
          held
            .filter(h => h.gid === gid)
            .flatMap(h =>
              [...live].flatMap(([leaf, sources]) =>
                h.leaves.has(leaf)
                  ? [...sources].flatMap(([source, list]) =>
                      list.flatMap(inst =>
                        modes().map(m => ({
                          epoch: h.epoch,
                          modeSeq: m,
                          leaf,
                          source,
                          instance: unhexOf(inst),
                          use: 'decrypt' as const,
                        }))
                      )
                    )
                  : []
              )
            )
        )
      )
    )
  }

  const rotated = () => {
    for (const cb of subs) cb()
  }

  const refresh = async (): Promise<boolean> => {
    const states = await Promise.all(
      groups.map(async g => [g, await env.mls.callState(g)] as const)
    )
    if (disposed) return false
    const t = now()
    for (const [gid, st] of states) {
      if (!st) continue
      for (const h of held)
        if (h.gid === gid && h.epoch !== st.epoch && h.until === null)
          h.until = t + FRAME_KEY_GRACE_MS
      for (const e of st.epochs) {
        const leaves = new Map(e.leaves.map(l => [l.leaf, l.username]))
        const at = held.find(h => h.gid === gid && h.epoch === e.epoch)
        if (at) at.leaves = leaves
        else
          held.push({
            gid,
            epoch: e.epoch,
            leaves,
            until: e.epoch === st.epoch ? null : t + FRAME_KEY_GRACE_MS,
          })
      }
      if (gid !== groups[0] || st.leaf === null) continue
      const next = { gid, epoch: st.epoch, leaf: st.leaf }
      if (own && own.gid === next.gid && own.epoch === next.epoch && own.leaf === next.leaf)
        continue
      if (!own) own = next
      else {
        switchTimer?.()
        switchTimer = time().after(SWITCH_DELAY_MS, () => {
          switchTimer = null
          own = next
          void sendKeys()
        })
      }
    }
    prune()
    await sendKeys()
    await rederive()
    rotated()
    return own !== null && senders.every(s => s.key !== null)
  }

  // Bounds on the instances taken from a leaf: per source, per leaf, and new ones per 10 s.
  const admit = (leaf: number, source: number, inst: string) => {
    const sources = live.get(leaf) ?? new Map<number, string[]>()
    const list = sources.get(source) ?? []
    if (list.includes(inst)) return true
    const t = now()
    const times = (taken.get(leaf) ?? []).filter(x => x > t - NEW_INSTANCE_WINDOW_MS)
    taken.set(leaf, times)
    if (times.length >= MAX_NEW_INSTANCES) {
      env.onUnverified?.(leaf)
      return false
    }
    times.push(t)
    list.push(inst)
    if (list.length > MAX_INSTANCES_PER_SOURCE) list.shift()
    sources.set(source, list)
    live.set(leaf, sources)
    let count = [...sources.values()].reduce((n, l) => n + l.length, 0)
    while (count > MAX_INSTANCES_PER_LEAF) {
      const most = [...sources.values()].sort((a, b) => b.length - a.length)[0]
      most.shift()
      count -= 1
    }
    return true
  }

  const getFor = (username: string | null) => (id: number, instance: Uint8Array) => {
    if (disposed) return null
    const { leaf, parity, source, low } = idParts(id)
    const m = modes().find(x => x % 2 === parity)
    if (m === undefined) return null
    const t = now()
    const candidates = held.filter(
      h => h.epoch % 256 === low && (h.until === null || h.until > t) && h.leaves.has(leaf)
    )
    const h = candidates.find(x => username === null || x.leaves.get(leaf) === username)
    if (!h) {
      if (candidates.length) env.onUnverified?.(leaf)
      return null
    }
    const ask = { epoch: h.epoch, modeSeq: m, leaf, source, instance, use: 'decrypt' as const }
    if (!admit(leaf, source, hexOf(instance))) return null
    const key = keys.get(tagOf(h.gid, ask))
    if (key !== undefined) return key
    void derive(h.gid, [ask])
    return null
  }

  const offEpoch = env.onEpoch(gid => {
    if (groups.includes(gid)) void refresh()
  })
  void env.mls.callWatch(call.group, true)

  return {
    forSender(source: FrameSource): SenderKeys {
      const code = SOURCE[source]
      const list = spares.get(code) ?? []
      const s = list.shift() ?? { source: code, instance: random(12), key: null, subs: new Set() }
      senders.push(s)
      void sendKeys()
      return {
        current: () => {
          if (!s.key) throw new Error(WAITING_FOR_KEYS)
          return s.key
        },
        onRotate: cb => (s.subs.add(cb), () => s.subs.delete(cb)),
      }
    },
    get: getFor(null),
    onRotate: cb => (subs.add(cb), () => subs.delete(cb)),
    from: username => ({
      forSender: () => {
        throw new Error('A peer view has no senders')
      },
      get: getFor(username),
      onRotate: cb => (subs.add(cb), () => subs.delete(cb)),
    }),
    setModeSeq(n: number, confirmed: boolean) {
      if (n <= modeSeq || n >= MODE_SEQ_LIMIT) return
      previous = { modeSeq, until: confirmed ? now() + FRAME_KEY_GRACE_MS : null }
      modeSeq = n
      void sendKeys().then(rederive).then(rotated)
    },
    setGroup(group: string) {
      if (groups[0] === group) return
      leaving.set(groups[0], now() + FRAME_KEY_GRACE_MS)
      groups = [group, ...groups.filter(g => g !== group)]
      leaving.delete(group)
      void env.mls.callWatch(group, true)
      void refresh()
    },
    ready: refresh,
    dispose() {
      disposed = true
      offEpoch()
      switchTimer?.()
      keys.clear()
      held.length = 0
      for (const g of groups) void env.mls.callWatch(g, false)
    },
  }
}

export const WAITING_FOR_KEYS = 'Waiting for encryption keys'

// The call lock of a device: one tab of a device is in a call at a time.
export async function callLock(deviceId: string): Promise<{ release(): void } | null> {
  const locks = typeof navigator === 'undefined' ? undefined : navigator.locks
  if (!locks) return { release: () => {} }
  return new Promise(resolve => {
    void locks.request(`rchat-call-${deviceId}`, { ifAvailable: true }, lock => {
      if (!lock) {
        resolve(null)
        return
      }
      return new Promise<void>(release => resolve({ release: () => release() }))
    })
  })
}

export const CALL_OPEN_ELSEWHERE = 'This call is open in another tab.'
