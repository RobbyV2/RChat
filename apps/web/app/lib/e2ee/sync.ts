// The device's group sync runs in the worker of the tab that owns the device (`mls_client.ts`):
// the page sends it the delivery service's events and takes its news, read here.
import {
  arr,
  bool,
  choice,
  int,
  nullable,
  obj,
  opt,
  str,
  tagged,
  type Infer,
  type Schema,
} from '../schema'
import { TRUST_RECORD } from './trust'

export type GroupState = 'live' | 'waiting' | 'paused' | 'resyncing' | 'catching_up'

const STATUS = obj({
  epoch: int(),
  state: choice('live', 'waiting', 'paused', 'resyncing', 'catching_up'),
})

// What the page shows of a group.
export type GroupStatus = Infer<typeof STATUS>

const PROGRESS = obj({ done: int(), total: int() })

export type Progress = Infer<typeof PROGRESS>

const POLICY_LEAF = obj({
  // The leaf's index; null for a leaf a commit adds, which has none until it merges.
  leaf: nullable(int()),
  kind: choice('d', 'g', 'c'),
  username: str(),
  device: str(),
  // base64url
  signaturePub: str(),
  // The commit changed this leaf's credential or signature key.
  changedKey: bool,
})

export type PolicyLeaf = Infer<typeof POLICY_LEAF>

const HOLDS = obj({
  // Unacknowledged unapproved devices of the DM peer.
  dmUnapproved: arr(str()),
  // Application names verified by the worker for this DM.
  dmApplications: opt(arr(obj({ device: str({ min: 1 }), name: str({ min: 1 }) }))),
  // Unapproved leaves of this account, other than this device.
  ownUnapproved: arr(POLICY_LEAF),
  serverUnapproved: int(),
})

export type Holds = Infer<typeof HOLDS>

// What the sync tells the page as it goes: a group's status (null once it is gone), how far a
// catch-up got (null when done), what a group holds back, a DM's group, a group joined again
// past epochs never read, and a trust record the sync changed.
export const SYNC_EVENT = tagged('kind', {
  status: obj({ gid: str(), status: nullable(STATUS) }),
  progress: obj({ progress: nullable(PROGRESS) }),
  holds: obj({ gid: str(), holds: HOLDS }),
  dm: obj({ dm: int(), gid: str() }),
  gap: obj({ gid: str() }),
  trust: obj({ record: TRUST_RECORD }),
}) satisfies Schema<unknown>

export type SyncEvent = Infer<typeof SYNC_EVENT>

// The instance's facts the sync reads: its host as groups are bound to it, the delivery
// service's key (base64url; null while encryption was never turned on), the compliance key and
// the limits.
export interface SyncSite {
  host: string
  dsKey: string | null
  complianceKey: string | null
  limits: {
    catchup_max_mib: number
    keypackages_per_device: number
    keypackage_days: number
  }
}

// This device as the sync names it.
export interface SyncMe {
  username: string
  device: string
  signaturePub: string
}
