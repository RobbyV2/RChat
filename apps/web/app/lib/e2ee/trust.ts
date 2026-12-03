// What this device trusts about other accounts' encryption keys: the key it first saw (trust on
// first use), the key the user verified, the highest values the server showed, and the devices
// the user acknowledged or blocked. The records live in the device's storage; the page keeps a
// copy the group sync reads.
import { ed25519 } from '@noble/curves/ed25519.js'
import type { Directory } from '../api/gen'
import { arr, bool, int, obj, opt, str, choice, type Infer } from '../schema'
import { unb64u } from './bytes'
import { accountBytes, rotateBytes } from './certs'
import type { TrustView } from './leaf_policy'

export type AccountTrust = 'unverified' | 'verified' | 'changed'

// Why the key changed: a rotation the old key signed, or a key that replaced it.
export type Cause = 'new_key' | 'replaced'

export const TRUST_RECORD = obj({
  username: str({ min: 1, max: 64 }),
  first_aek: str({ max: 64 }),
  verified_aek: opt(str({ max: 64 })),
  verified_at: opt(int()),
  identity_seq: int(),
  account_at: int(),
  approved_only: bool,
  acked_devices: arr(str({ max: 32 }), { max: 256 }),
  blocked_devices: arr(str({ max: 32 }), { max: 256 }),
  changed_at: opt(int()),
  cause: opt(choice('new_key', 'replaced')),
})

export type TrustRecord = Infer<typeof TRUST_RECORD>

export interface Seen {
  aek: string
  identity_seq: number
  account_at: number
  approved_only: boolean
  cause?: Cause
}

export type Observed = 'none' | 'key_changed' | 'refused_lower'

export const stateOf = (r: TrustRecord | undefined, aek: string): AccountTrust =>
  !r?.verified_aek ? 'unverified' : r.verified_aek === aek ? 'verified' : 'changed'

// How an account's key reads on this device now; null for an account it knows no key of.
export const trustOf = (
  trust: Readonly<Record<string, TrustRecord>>,
  username: string
): AccountTrust | null => {
  const r = trust[username]
  return r ? stateOf(r, r.first_aek) : null
}

const LIST_MAX = 256

const added = (list: string[], id: string): string[] =>
  list.includes(id) ? list : [...list, id].slice(-LIST_MAX)

// Takes what the server shows now. A lower identity sequence is refused and keeps the record; a
// new key moves `first_aek` and notes when and why; an older account record keeps the newer one.
export const observe = (
  username: string,
  r: TrustRecord | undefined,
  seen: Seen,
  now: number
): { next: TrustRecord; event: Observed } => {
  if (!r)
    return {
      next: {
        username,
        first_aek: seen.aek,
        identity_seq: seen.identity_seq,
        account_at: seen.account_at,
        approved_only: seen.approved_only,
        acked_devices: [],
        blocked_devices: [],
      },
      event: 'none',
    }
  if (seen.identity_seq < r.identity_seq) return { next: r, event: 'refused_lower' }
  const account =
    seen.account_at >= r.account_at
      ? { account_at: seen.account_at, approved_only: seen.approved_only }
      : { account_at: r.account_at, approved_only: r.approved_only }
  if (seen.aek === r.first_aek)
    return { next: { ...r, ...account, identity_seq: seen.identity_seq }, event: 'none' }
  const { cause: _cause, ...rest } = r
  void _cause
  return {
    next: {
      ...rest,
      ...account,
      first_aek: seen.aek,
      identity_seq: seen.identity_seq,
      changed_at: now,
      ...(seen.cause ? { cause: seen.cause } : {}),
    },
    event: 'key_changed',
  }
}

export const verify = (r: TrustRecord, aek: string, now: number): TrustRecord => ({
  ...r,
  verified_aek: aek,
  verified_at: now,
})

export const ack = (r: TrustRecord, device: string): TrustRecord => ({
  ...r,
  acked_devices: added(r.acked_devices, device),
})

export const block = (r: TrustRecord, device: string, on: boolean): TrustRecord => ({
  ...r,
  blocked_devices: on
    ? added(r.blocked_devices, device)
    : r.blocked_devices.filter(d => d !== device),
})

// A record restored from a backup or another device, merged into this one. The higher identity
// sequence and the newer account record win, a restored value never replaces a newer local one,
// and acknowledged and blocked devices add up.
export const merge = (local: TrustRecord, restored: TrustRecord): TrustRecord => {
  const key =
    restored.identity_seq > local.identity_seq
      ? {
          first_aek: restored.first_aek,
          identity_seq: restored.identity_seq,
          ...(restored.changed_at !== undefined ? { changed_at: restored.changed_at } : {}),
          ...(restored.cause ? { cause: restored.cause } : {}),
        }
      : {}
  const account =
    restored.account_at > local.account_at
      ? { account_at: restored.account_at, approved_only: restored.approved_only }
      : {}
  const verified =
    restored.verified_aek !== undefined && (restored.verified_at ?? 0) > (local.verified_at ?? -1)
      ? { verified_aek: restored.verified_aek, verified_at: restored.verified_at ?? 0 }
      : {}
  return {
    ...local,
    ...key,
    ...account,
    ...verified,
    acked_devices: restored.acked_devices.reduce(added, local.acked_devices),
    blocked_devices: restored.blocked_devices.reduce(added, local.blocked_devices),
  }
}

const verifies = (sig: string | null | undefined, msg: Uint8Array, key: Uint8Array) => {
  const s = sig ? unb64u(sig) : null
  if (!s || s.length !== 64 || key.length !== 32) return false
  try {
    return ed25519.verify(s, msg, key)
  } catch {
    return false
  }
}

// What the directory shows of `username`'s key, or null for an account without one.
export const seenOf = (username: string, dir: Directory): Seen | null => {
  const aek = dir.identity_pub ? unb64u(dir.identity_pub) : null
  if (!dir.identity_pub || !aek || aek.length !== 32 || dir.identity_seq === null) return null
  const rec = dir.account
  const approvedOnly =
    !!rec?.approved_only && verifies(rec.sig, accountBytes(username, true, rec.at), aek)
  const last = dir.rotations.find(r => r.seq === dir.identity_seq)
  const old = last?.old_pub ? unb64u(last.old_pub) : null
  const cause: Cause | undefined = !last
    ? undefined
    : old && verifies(last.sig, rotateBytes(username, old, aek, last.seq), old)
      ? 'new_key'
      : 'replaced'
  return {
    aek: dir.identity_pub,
    identity_seq: dir.identity_seq,
    account_at: rec?.at ?? 0,
    approved_only: approvedOnly,
    ...(cause ? { cause } : {}),
  }
}

export const causeText = (c: Cause | undefined) =>
  c === 'new_key' ? 'They made a new key' : c === 'replaced' ? 'Their key was replaced' : null

// How long a key change of an unverified account stays marked.
export const CHANGE_MARK_MS = 30 * 86_400_000

export const recentChange = (r: TrustRecord | undefined, now: number) =>
  !!r?.changed_at && now - r.changed_at < CHANGE_MARK_MS

export interface TrustStore {
  all(): Promise<TrustRecord[]>
  put(r: TrustRecord): Promise<void>
}

export interface TrustBook {
  load(): Promise<void>
  get(username: string): TrustRecord | undefined
  all(): Record<string, TrustRecord>
  // Takes `username`'s directory entry; what changed.
  see(username: string, dir: Directory): Promise<Observed>
  verify(username: string, aek: string): Promise<void>
  ack(username: string, device: string): Promise<void>
  block(username: string, device: string, on: boolean): Promise<void>
  view: TrustView
}

// The page's copy of the records, written through to `store` and reported by `changed`.
export function trustBook(
  store: TrustStore,
  now: () => number,
  changed: (all: Record<string, TrustRecord>) => void
): TrustBook {
  let records: Record<string, TrustRecord> = {}
  const put = async (r: TrustRecord) => {
    records = { ...records, [r.username]: r }
    changed(records)
    await store.put(r)
  }
  const edit = async (username: string, fn: (r: TrustRecord) => TrustRecord) => {
    const r = records[username]
    if (r) await put(fn(r))
  }
  return {
    async load() {
      const all = await store.all()
      records = Object.fromEntries(all.map(r => [r.username, r]))
      changed(records)
    },
    get: username => records[username],
    all: () => records,
    async see(username, dir) {
      const seen = seenOf(username, dir)
      if (!seen) return 'none'
      const { next, event } = observe(username, records[username], seen, now())
      if (next !== records[username]) await put(next)
      return event
    },
    verify: (username, aek) => edit(username, r => verify(r, aek, now())),
    ack: (username, device) => edit(username, r => ack(r, device)),
    block: (username, device, on) => edit(username, r => block(r, device, on)),
    view: {
      aek: username => records[username]?.first_aek,
      acked: device => Object.values(records).some(r => r.acked_devices.includes(device)),
      approvedOnly: username => records[username]?.approved_only ?? false,
    },
  }
}
