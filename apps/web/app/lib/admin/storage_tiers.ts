import { bool, choice, int, obj, str, type Infer } from '../schema'

export const tierLimits = [
  { key: 'filecoin_min_mib', field: 'min_mib', label: 'Minimum file size in MiB', max: 1024 },
  {
    key: 'filecoin_spend_cap_month',
    field: 'spend_cap_month',
    label: 'Monthly commitment cap in USDFC',
    max: 1_000_000_000,
  },
] as const

const schedule = obj({
  class: str(),
  warm_read_by: int(),
  cold_read_by: int().nullable(),
  excluded_temporary_pins: int({ min: 0 }),
})

export const filecoinStatus = obj({
  enabled: bool,
  min_mib: int({ min: 0, max: tierLimits[0].max }),
  spend_cap_month: int({ min: 0, max: tierLimits[1].max }),
  committed_month: str().nullable(),
  minimum_exceeds_upload_limit: bool,
  local_staging: bool,
  warm: choice('off', 'wallet_required', 'unavailable', 'low_balance'),
  cold: choice('off', 'unavailable'),
  schedules: schedule.array(),
}).refine(
  value =>
    value.enabled
      ? value.warm !== 'off' && value.cold !== 'off'
      : value.warm === 'off' && value.cold === 'off' && !value.schedules.length,
  'tier states consistent with the site switch'
)

export type FilecoinStatus = Infer<typeof filecoinStatus>
type Limit = (typeof tierLimits)[number]['key']
export type FilecoinDraft = Partial<{ filecoin: boolean } & Record<Limit, string>>
type FilecoinPatch = Partial<{ filecoin: boolean } & Record<Limit, number>>

// Keep empty inputs distinct from zero. Zero disables spending but allows
// files of any size when used for the minimum.
export function filecoinChanges(before: FilecoinStatus, draft: FilecoinDraft, locked: string[]) {
  const patch: FilecoinPatch = {}
  if (
    draft.filecoin !== undefined &&
    draft.filecoin !== before.enabled &&
    !locked.includes('filecoin')
  )
    patch.filecoin = draft.filecoin
  for (const { key, field, max } of tierLimits) {
    const text = draft[key]
    if (text === undefined || locked.includes(key)) continue
    const value = Number(text)
    if (!/^\d+$/.test(text) || !Number.isSafeInteger(value) || value > max) return null
    if (before[field] !== value) patch[key] = value
  }
  return patch
}

// The server recomputes unread cutoffs on every GET. Compare only inputs
// to the policy, so the passage of time alone cannot invalidate an edit.
export function sameTierPolicy(before: FilecoinStatus, after: FilecoinStatus) {
  return (
    before.enabled === after.enabled &&
    before.min_mib === after.min_mib &&
    before.local_staging === after.local_staging &&
    before.spend_cap_month === after.spend_cap_month &&
    before.warm === after.warm &&
    before.cold === after.cold
  )
}

export const coldUnavailable = "Cold storage through Filecoin Onchain Cloud isn't available yet"
