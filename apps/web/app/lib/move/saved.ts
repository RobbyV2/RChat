// A running move, kept for this tab so a reload picks it up: this device's seat, the pair once
// both people confirmed, and on the new device the plan and what it applied. It goes when the
// tab closes or the move ends.
import { fromBase64Url, toBase64Url } from '../bytes'
import type { StorageLike } from '../settings'
import { arr, bool, int, obj, opt, parseJson, record, str, type Infer } from '../schema'
import { Secret, TO_STORE } from '../secret'
import { decodeMessage, encodeFrame, moveOrigin, type Plan } from './frames'
import { Paired, isRefused, type Role } from './protocol'
import type { Saved } from './receiver'

const KEY = 'rchat_move'

const stored = obj({
  v: int({ min: 1, max: 1 }),
  old: bool,
  origin: moveOrigin,
  slot: str({ max: 64 }),
  seat: str({ max: 64 }),
  expires: int({ min: 0 }),
  limit: opt(int({ min: 0 })),
  pair: opt(str({ max: 512 })),
  plan: opt(str({ max: 2 * 1024 * 1024 })),
  done: opt(arr(str({ max: 1024 }), { max: 1024 })),
  // Where identities of the old device landed here: their local ids on this device.
  landed: opt(record(str({ max: 128 }))),
  // The old device's offer, to make again after a reload.
  manifest: opt(str({ max: 2 * 1024 * 1024 })),
})
type Stored = Infer<typeof stored>

export interface SavedMove {
  role: Role
  origin: string
  slot: string
  seat: string
  // Unix milliseconds when the relay ends the move.
  expires: number
  limit: number | null
  paired: Paired | null
  progress: Saved | null
  manifest: string | null
  landed: Record<string, string>
}

const read = (store: StorageLike): Stored | null => {
  const text = store.getItem(KEY)
  if (text === null) return null
  const r = parseJson(text, stored)
  return r.ok ? r.value : null
}

export const loadMove = (store: StorageLike, now: number): SavedMove | null => {
  const s = read(store)
  if (!s || s.expires <= now) {
    if (s) store.removeItem(KEY)
    return null
  }
  let paired: Paired | null = null
  if (s.pair) {
    const back = Paired.restore(Secret.of(fromBase64Url(s.pair)))
    if (isRefused(back)) return null
    paired = back
  }
  let progress: Saved | null = null
  if (s.plan) {
    const m = decodeMessage(fromBase64Url(s.plan))
    if (m.is === 'frame' && m.frame.kind === 'plan')
      progress = { plan: m.frame as Plan, done: s.done ?? [] }
  }
  return {
    role: s.old ? 'old' : 'new',
    origin: s.origin,
    slot: s.slot,
    seat: s.seat,
    expires: s.expires,
    limit: s.limit ?? null,
    paired,
    progress,
    manifest: s.manifest ?? null,
    landed: s.landed ?? {},
  }
}

// Which device this tab was in a move it can pick up, without opening the pair.
export const savedRole = (store: StorageLike, now: number): Role | null => {
  const s = read(store)
  return s && s.expires > now && s.pair ? (s.old ? 'old' : 'new') : null
}

const write = (store: StorageLike, s: Stored) => store.setItem(KEY, JSON.stringify(s))

export const saveSeat = (
  store: StorageLike,
  seat: Pick<SavedMove, 'role' | 'origin' | 'slot' | 'seat' | 'expires' | 'limit'>
) =>
  write(store, {
    v: 1,
    old: seat.role === 'old',
    origin: seat.origin,
    slot: seat.slot,
    seat: seat.seat,
    expires: seat.expires,
    ...(seat.limit === null ? {} : { limit: seat.limit }),
  })

export const savePair = (store: StorageLike, paired: Paired) => {
  const s = read(store)
  if (s) write(store, { ...s, pair: toBase64Url(paired.export().reveal(TO_STORE)) })
}

export const saveProgress = (store: StorageLike, progress: Saved) => {
  const s = read(store)
  if (s)
    write(store, {
      ...s,
      plan: toBase64Url(encodeFrame(progress.plan)),
      done: progress.done,
    })
}

export const saveManifest = (store: StorageLike, manifest: string) => {
  const s = read(store)
  if (s) write(store, { ...s, manifest })
}

export const saveLanded = (store: StorageLike, landed: Record<string, string>) => {
  const s = read(store)
  if (s) write(store, { ...s, landed })
}

export const forgetMove = (store: StorageLike) => store.removeItem(KEY)
