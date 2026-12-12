// Call keys from the MLS group of a call's audience. The secrets are worked out in the MLS
// worker (engine.ts `callKeys`); the page holds only non-extractable keys. Every sender transform
// draws its own instance, so no key and counter pair repeats whatever starts or stops.
import { hkdfExpand } from '../crypto/kdf'
import { cat, lp, u32, u8 } from './bytes'
import type { Scope } from './envelope'
import {
  INSTANCE_BYTES,
  instanceTag,
  type FrameKey,
  type FrameKeys,
  type FrameSource,
  type SenderKeys,
} from '../sfu/keys'
import { time } from '../platform/time'
import type { Time } from '../clock'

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
  hkdfExpand('sha256', callRoot, cat(lp('rchat sframe v1'), lp(scope), callId, u32(modeSeq)), 32)

export const frameKeyBytes = (
  secret: Uint8Array,
  leaf: number,
  source: number,
  instance: Uint8Array
): Uint8Array<ArrayBuffer> =>
  new Uint8Array(
    hkdfExpand(
      'sha256',
      secret,
      cat(lp('rchat sframe key v2'), u32(leaf), u8(source), instance),
      16
    )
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
  clock?: Pick<Time, 'elapsed' | 'after'>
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

interface Slot {
  ask: CallKeyAsk
  key?: CryptoKey | null
  pending?: Promise<void>
}

interface Sending {
  gid: string
  epoch: number
  leaf: number
}

interface Sender {
  source: number
  instance: Uint8Array
  key: FrameKey | null
  slot?: Slot
  subs: Set<() => void>
}

interface Held {
  gid: string
  epoch: number
  leaves: Map<number, string>
  until: number | null
}

interface Received {
  source: number
  instance: Uint8Array
  // A slot lives only as long as this instance, epoch and mode are accepted.
  slots: Map<Held, Map<number, Slot>>
}

const sources = new Set(Object.values(SOURCE))

// Spare sender instances per source, with keys made ahead, so forSender answers at once.
const SPARES = 2

// The FrameKeys of one call in the MLS group `group`: own senders under the sending epoch and
// `mode_seq`, received frames resolved by id and instance among the held epochs.
export function mlsCallKeys(
  call: { scope: Scope; group: string; callId: string; modeSeq: number },
  env: CallEnv
): CallKeys {
  const clock = env.clock ?? time()
  const now = () => clock.elapsed()
  const random = env.random ?? ((n: number) => crypto.getRandomValues(new Uint8Array(n)))
  let disposed = false
  let modeSeq = call.modeSeq
  let previous: { modeSeq: number; until: number | null } | null = null
  let groups = [call.group]
  const leaving = new Map<string, number>()
  let own: Sending | null = null
  let target: Sending | null = null
  const held: Held[] = []
  const senders = new Set<Sender>()
  const spares = new Map<number, Sender[]>()
  const subs = new Set<() => void>()
  const live = new Map<number, Map<string, Received>>()
  const taken = new Map<number, number[]>()
  let switchTimer: (() => void) | null = null
  let expiry: (() => void) | null = null
  let generation = 0
  let notifying = false

  // A flush asks again about historical frames. It must never readmit an evicted instance.
  const rotated = () => {
    if (disposed || notifying) return
    notifying = true
    try {
      for (const cb of subs) cb()
    } finally {
      notifying = false
    }
  }

  // All callers awaiting the same slot share its batch, including a second ready() while
  // the first request is in flight. Late replies can only fill their original slots.
  const derive = async (gid: string, slots: Slot[]) => {
    const pending = new Set<Promise<void>>()
    const todo = slots.filter(slot => {
      if (slot.pending) pending.add(slot.pending)
      return !slot.pending && slot.key === undefined
    })
    if (todo.length) {
      const job = env.mls
        .callKeys(
          gid,
          call.scope,
          call.callId,
          todo.map(s => s.ask)
        )
        .then(out => {
          if (!disposed) todo.forEach((slot, i) => (slot.key = out[i] ?? null))
        })
        .finally(() => {
          for (const slot of todo) slot.pending = undefined
        })
      pending.add(job)
      for (const slot of todo) slot.pending = job
    }
    await Promise.all(pending)
  }

  const spare = (source: number): Sender => ({
    source,
    instance: random(INSTANCE_BYTES),
    key: null,
    subs: new Set(),
  })

  const pauseSending = () => {
    for (const list of spares.values()) for (const s of list) s.key = null
    for (const s of senders) {
      if (!s.key) continue
      s.key = null
      for (const cb of s.subs) cb()
    }
  }

  const sendKeys = async () => {
    const at = own
    if (!at || disposed) return
    for (const source of sources) {
      const list = spares.get(source) ?? []
      while (list.length < SPARES) list.push(spare(source))
      spares.set(source, list)
    }
    const seq = modeSeq
    const all = [...senders, ...[...spares.values()].flat()]
    const slots = all.map((s): Slot => {
      const old = s.slot
      if (old && old.ask.modeSeq === seq) return old
      return (s.slot = {
        ask: {
          epoch: at.epoch,
          modeSeq: seq,
          leaf: at.leaf,
          source: s.source,
          instance: s.instance,
          use: 'encrypt',
        },
      })
    })
    try {
      await derive(at.gid, slots)
    } catch (error) {
      if (!disposed && own === at && modeSeq === seq) pauseSending()
      throw error
    }
    if (disposed || own !== at || modeSeq !== seq) return
    if (slots.some(slot => !slot.key)) {
      for (const slot of slots) if (!slot.key) slot.key = undefined
      pauseSending()
      return
    }
    const moved: Sender[] = []
    for (const s of all) {
      const key = s.slot?.key
      if (!key || s.key?.key === key) continue
      s.key = { id: frameId(at.leaf, seq, s.source, at.epoch), instance: s.instance, key }
      moved.push(s)
    }
    for (const s of moved) for (const cb of s.subs) cb()
  }

  const modes = () => {
    const out = [modeSeq]
    if (previous && (previous.until === null || previous.until > now())) out.push(previous.modeSeq)
    else if (modeSeq + 1 < MODE_SEQ_LIMIT) out.push(modeSeq + 1)
    return out
  }

  const prune = () => {
    expiry?.()
    const t = now()
    if (previous && previous.until !== null && previous.until <= t) previous = null
    for (const [g, until] of leaving) {
      if (until > t) continue
      groups = groups.filter(x => x !== g)
      leaving.delete(g)
      void env.mls.callWatch(g, false).catch(() => {})
    }
    for (let i = held.length - 1; i >= 0; i--) {
      const h = held[i]
      if (!groups.includes(h.gid) || (h.until !== null && h.until <= t)) held.splice(i, 1)
    }
    if (own && !groups.includes(own.gid)) {
      own = null
      pauseSending()
    }
    held.sort(
      (a, b) =>
        Number(a.until !== null) - Number(b.until !== null) ||
        groups.indexOf(a.gid) - groups.indexOf(b.gid) ||
        b.epoch - a.epoch
    )
    held.splice(MAX_HELD_EPOCHS)
    const accepted = modes()
    for (const [leaf, entries] of live) {
      if (!held.some(h => h.leaves.has(leaf))) {
        live.delete(leaf)
        taken.delete(leaf)
        continue
      }
      for (const { slots } of entries.values()) {
        for (const [h, keys] of slots) {
          if (!held.includes(h) || !h.leaves.has(leaf)) slots.delete(h)
          else for (const seq of keys.keys()) if (!accepted.includes(seq)) keys.delete(seq)
        }
      }
    }
    const next = Math.min(
      previous?.until ?? Infinity,
      ...leaving.values(),
      ...held.map(h => h.until ?? Infinity)
    )
    expiry = Number.isFinite(next)
      ? clock.after(next - t, () => {
          prune()
          rotated()
        })
      : null
  }

  const receiveSlot = (r: Received, h: Held, leaf: number, seq: number) => {
    const slots = r.slots.get(h) ?? new Map<number, Slot>()
    r.slots.set(h, slots)
    const old = slots.get(seq)
    if (old) return old
    const slot: Slot = {
      ask: {
        epoch: h.epoch,
        modeSeq: seq,
        leaf,
        source: r.source,
        instance: r.instance,
        use: 'decrypt',
      },
    }
    slots.set(seq, slot)
    return slot
  }

  const rederive = async () => {
    if (disposed) return
    const batches = new Map<string, Slot[]>()
    const accepted = modes()
    for (const h of held) {
      const batch = batches.get(h.gid) ?? []
      for (const [leaf, entries] of live) {
        if (!h.leaves.has(leaf)) continue
        for (const r of entries.values())
          for (const seq of accepted) batch.push(receiveSlot(r, h, leaf, seq))
      }
      batches.set(h.gid, batch)
    }
    await Promise.all([...batches].map(([gid, batch]) => derive(gid, batch)))
  }

  const switchTo = (next: Sending) => {
    target = null
    if (own) pauseSending()
    own = next
    for (const s of senders) s.slot = undefined
    for (const list of spares.values()) for (const s of list) s.slot = undefined
  }

  const refresh = async (): Promise<boolean> => {
    if (disposed) return false
    const run = ++generation
    const states = await Promise.all(
      groups.map(async g => [g, await env.mls.callState(g)] as const)
    )
    if (disposed || run !== generation) return false
    const t = now()
    for (const [gid, st] of states) {
      if (!groups.includes(gid)) continue
      if (!st || st.leaf === null) {
        if (gid === groups[0]) {
          switchTimer?.()
          target = null
          own = null
          pauseSending()
        }
        for (const h of held) if (h.gid === gid) h.until = t
        continue
      }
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
      if (gid !== groups[0]) continue
      const next = { gid, epoch: st.epoch, leaf: st.leaf }
      const same = (a: Sending | null) =>
        a?.gid === gid && a.epoch === next.epoch && a.leaf === next.leaf
      if (same(target)) continue
      switchTimer?.()
      target = null
      if (same(own)) continue
      if (!own) switchTo(next)
      else {
        target = next
        switchTimer = clock.after(SWITCH_DELAY_MS, () => {
          switchTimer = null
          switchTo(next)
          void sendKeys().catch(() => {})
        })
      }
    }
    prune()
    try {
      await Promise.all([sendKeys(), rederive()])
    } finally {
      if (run === generation) rotated()
    }
    if (disposed || run !== generation) return false
    return (
      own?.gid === groups[0] &&
      [...senders].every(s => s.key !== null) &&
      [...spares.values()].every(list => list.every(s => s.key !== null))
    )
  }

  // Map order is the last use of each instance across all four sources of this leaf.
  const admit = (leaf: number, source: number, instance: Uint8Array) => {
    const entries = live.get(leaf) ?? new Map<string, Received>()
    const tag = instanceTag(source, instance)
    const found = entries.get(tag)
    if (notifying) return found
    if (found) {
      entries.delete(tag)
      entries.set(tag, found)
      return found
    }
    const t = now()
    const times = (taken.get(leaf) ?? []).filter(x => x > t - NEW_INSTANCE_WINDOW_MS)
    taken.set(leaf, times)
    if (times.length >= MAX_NEW_INSTANCES) {
      env.onUnverified?.(leaf)
      return
    }
    times.push(t)
    const same = [...entries].filter(([, r]) => r.source === source)
    if (same.length >= MAX_INSTANCES_PER_SOURCE) entries.delete(same[0][0])
    if (entries.size >= MAX_INSTANCES_PER_LEAF) entries.delete(entries.keys().next().value!)
    const r: Received = { source, instance: instance.slice(), slots: new Map() }
    entries.set(tag, r)
    live.set(leaf, entries)
    return r
  }

  const getFor = (username: string | null) => (id: number, instance: Uint8Array) => {
    if (disposed || !Number.isSafeInteger(id) || id < 0 || id >= 2 ** 40) return null
    if (instance.length !== INSTANCE_BYTES) return null
    const { leaf, parity, source, low } = idParts(id)
    if (!sources.has(source)) return null
    const m = modes().find(x => x % 2 === parity)
    if (m === undefined) return null
    const t = now()
    const candidates = held.filter(
      h =>
        h.epoch % 256 === low &&
        (h.until === null || h.until > t) &&
        (leaving.get(h.gid) ?? Infinity) > t &&
        h.leaves.has(leaf)
    )
    // The header has only the low epoch byte. During a group move a lookup
    // without a track owner primes both groups, each under its own leaf map.
    const matches =
      username === null ? candidates : candidates.filter(h => h.leaves.get(leaf) === username)
    if (!matches.length) {
      if (candidates.length && !notifying) env.onUnverified?.(leaf)
      return null
    }
    const r = admit(leaf, source, instance)
    if (!r) return null
    let key: CryptoKey | null = null
    for (const h of matches) {
      const slot = receiveSlot(r, h, leaf, m)
      if (h === matches[0]) key = slot.key ?? null
      if (slot.key !== undefined || slot.pending) continue
      void derive(h.gid, [slot])
        .then(() => {
          if (slot.key && r.slots.get(h)?.get(m) === slot) rotated()
        })
        .catch(() => {})
    }
    return key
  }

  const offEpoch = env.onEpoch(gid => {
    if (groups.includes(gid)) void refresh().catch(() => {})
  })
  void env.mls.callWatch(call.group, true).catch(() => {})

  return {
    forSender(source: FrameSource): SenderKeys {
      if (disposed) throw new Error(WAITING_FOR_KEYS)
      const code = SOURCE[source]
      const s = spares.get(code)?.shift() ?? spare(code)
      senders.add(s)
      void sendKeys().catch(() => {})
      return {
        current: () => {
          if (!s.key) throw new Error(WAITING_FOR_KEYS)
          return s.key
        },
        onRotate: cb => (s.subs.add(cb), () => s.subs.delete(cb)),
        release: () => {
          senders.delete(s)
          s.key = null
          s.slot = undefined
          s.subs.clear()
        },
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
      if (disposed || !Number.isInteger(n) || n < modeSeq || n >= MODE_SEQ_LIMIT) return
      if (n === modeSeq) {
        if (confirmed && previous?.until === null) {
          previous.until = now() + FRAME_KEY_GRACE_MS
          prune()
        }
        return
      }
      previous = { modeSeq, until: confirmed ? now() + FRAME_KEY_GRACE_MS : null }
      modeSeq = n
      prune()
      void Promise.all([sendKeys(), rederive()]).then(rotated).catch(rotated)
    },
    setGroup(group: string) {
      if (disposed || groups[0] === group) return
      switchTimer?.()
      target = null
      leaving.set(groups[0], now() + FRAME_KEY_GRACE_MS)
      if (!leaving.delete(group)) void env.mls.callWatch(group, true).catch(() => {})
      groups = [group, ...groups.filter(g => g !== group)]
      for (const old of groups.slice(MAX_HELD_EPOCHS)) leaving.set(old, now())
      prune()
      void refresh().catch(() => {})
    },
    ready: refresh,
    dispose() {
      if (disposed) return
      disposed = true
      pauseSending()
      for (const cb of subs) cb()
      offEpoch()
      switchTimer?.()
      expiry?.()
      for (const s of senders) {
        s.slot = undefined
        s.subs.clear()
      }
      senders.clear()
      spares.clear()
      live.clear()
      taken.clear()
      subs.clear()
      held.length = 0
      for (const g of groups) void env.mls.callWatch(g, false).catch(() => {})
    },
  }
}

export const WAITING_FOR_KEYS = 'Waiting for encryption keys'

// The call lock of a device: one tab of a device is in a call at a time.
export async function callLock(deviceId: string): Promise<{ release(): void } | null> {
  const locks = typeof navigator === 'undefined' ? undefined : navigator.locks
  if (!locks) return { release: () => {} }
  return new Promise((resolve, reject) => {
    void locks
      .request(`rchat-call-${deviceId}`, { ifAvailable: true }, lock => {
        if (!lock) {
          resolve(null)
          return
        }
        return new Promise<void>(release => resolve({ release }))
      })
      .catch(reject)
  })
}

export const CALL_OPEN_ELSEWHERE = 'This call is open in another tab.'
