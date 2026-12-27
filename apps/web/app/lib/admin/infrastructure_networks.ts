import type { ops } from '../api/gen'
import type { ResultOf } from '../api/ops'

export type Infrastructure = ResultOf<typeof ops.admin_infrastructure>
export type AddressCard = ResultOf<typeof ops.admin_renew_address_card>
export type MeshOptions = Infrastructure['mesh']

export function arnsName(input: string) {
  const name = input.trim().toLowerCase()
  return name.length <= 63 &&
    name.split('_').every(label => /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(label))
    ? name
    : null
}

export const meshLimits = [
  { key: 'mesh_rate_secs', label: 'Seconds between radio messages', min: 10, max: 3600 },
  { key: 'mesh_days_kept', label: 'Days to accept delayed messages', min: 1, max: 90 },
  { key: 'mesh_days_ahead', label: 'Days of keys for offline reading', min: 1, max: 30 },
  {
    key: 'mesh_held_per_hour',
    label: 'Held messages per account and space per hour',
    min: 10,
    max: 100000,
  },
  { key: 'mesh_uplink_per_min', label: 'Messages per gateway per minute', min: 1, max: 6000 },
] as const

type Limits = (typeof meshLimits)[number]['key']
export type MeshDraft = Partial<Record<Limits, string> & Pick<MeshOptions, 'mesh' | 'mesh_uplink'>>

// Send only touched, unlocked settings. Turning pairing on never opts the
// operator into accepting uploads when that switch was off.
export function meshChanges(before: MeshOptions, draft: MeshDraft, locked: string[]) {
  const patch: Partial<MeshOptions> = {}
  for (const key of ['mesh', 'mesh_uplink'] as const) {
    const value = draft[key]
    if (value !== undefined && value !== before[key] && !locked.includes(key)) patch[key] = value
  }
  for (const { key, min, max } of meshLimits) {
    const text = draft[key]
    if (text === undefined || locked.includes(key)) continue
    const value = Number(text)
    if (!/^\d+$/.test(text) || !Number.isSafeInteger(value) || value < min || value > max)
      return null
    if (value !== before[key]) patch[key] = value
  }
  return patch
}
