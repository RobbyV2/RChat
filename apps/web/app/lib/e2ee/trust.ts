// What this device trusts about other accounts' encryption keys: the key it first saw (trust on
// first use), the key the user verified, the highest values the server showed, and the devices
// the user acknowledged or blocked. The device keeps the records and changes them in the worker
// that owns it; the page keeps a copy to show.
import type { Directory } from '../api/gen'
import { arr, bool, int, obj, opt, str, choice, type Infer } from '../schema'

export type AccountTrust = 'unverified' | 'verified' | 'changed'

// Why the key changed: a rotation the old key signed, or a key that replaced it.
export type Cause = 'new_key' | 'replaced'

// An account key as base64url text: a signature key of the profile's suite.
const AEK = str({ max: 4096 })

export const TRUST_RECORD = obj({
  username: str({ min: 1, max: 64 }),
  first_aek: AEK,
  verified_aek: opt(AEK),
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

export const causeText = (c: Cause | undefined) =>
  c === 'new_key' ? 'They made a new key' : c === 'replaced' ? 'Their key was replaced' : null

// How long a key change of an unverified account stays marked.
export const CHANGE_MARK_MS = 30 * 86_400_000

export const recentChange = (r: TrustRecord | undefined, now: number) =>
  !!r?.changed_at && now - r.changed_at < CHANGE_MARK_MS

// The device's trust calls, which run in the worker that owns it.
export interface TrustCalls {
  trust(): Promise<TrustRecord[]>
  trustSee(
    username: string,
    dir: Directory
  ): Promise<{ event: Observed; record: TrustRecord | null }>
  trustEdit(username: string, edit: TrustEdit): Promise<TrustRecord | null>
}

export type TrustEdit =
  | { verify: { aek: string } }
  | { ack: { device: string } }
  | { block: { device: string; on: boolean } }

export interface TrustBook {
  load(): Promise<void>
  get(username: string): TrustRecord | undefined
  all(): Record<string, TrustRecord>
  // Takes `username`'s directory entry; what changed.
  see(username: string, dir: Directory): Promise<Observed>
  verify(username: string, aek: string): Promise<void>
  ack(username: string, device: string): Promise<void>
  block(username: string, device: string, on: boolean): Promise<void>
  // A record the device changed on its own.
  take(r: TrustRecord): void
}

// The page's copy of the records the device keeps, reported by `changed`.
export function trustBook(
  calls: TrustCalls,
  changed: (all: Record<string, TrustRecord>) => void
): TrustBook {
  let records: Record<string, TrustRecord> = {}
  const take = (r: TrustRecord | null) => {
    if (!r) return
    records = { ...records, [r.username]: r }
    changed(records)
  }
  return {
    async load() {
      const all = await calls.trust()
      records = Object.fromEntries(all.map(r => [r.username, r]))
      changed(records)
    },
    get: username => records[username],
    all: () => records,
    async see(username, dir) {
      const out = await calls.trustSee(username, dir)
      take(out.record)
      return out.event
    },
    verify: async (username, aek) => take(await calls.trustEdit(username, { verify: { aek } })),
    ack: async (username, device) => take(await calls.trustEdit(username, { ack: { device } })),
    block: async (username, device, on) =>
      take(await calls.trustEdit(username, { block: { device, on } })),
    take,
  }
}
