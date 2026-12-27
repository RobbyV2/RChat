import type { ops } from '../api/gen'
import type { ResultOf } from '../api/ops'

export type PlacementGroups = ResultOf<typeof ops.placement_groups>
export type PlacementGroup = PlacementGroups['groups'][number]
export type CopyPage = ResultOf<typeof ops.list_copies>
export type SiteCopy = CopyPage['copies'][number]

export function placementTags(input: string) {
  const tags = input
    .trim()
    .split(/[\s,]+/)
    .filter(Boolean)
  if (
    (input.trim() && !tags.length) ||
    tags.length > 8 ||
    tags.some(tag => !/^[a-z0-9._-]{1,63}=[a-z0-9._-]{1,63}$/.test(tag))
  )
    return null
  const keys = tags.map(tag => tag.split('=')[0])
  return new Set(keys).size === tags.length ? tags : null
}

export function groupKeyError(key: string, groups: PlacementGroup[]) {
  if (key === 'default') return 'The default group is reserved.'
  if (!/^[a-z0-9-]{1,32}$/.test(key)) return 'Use 1 to 32 lowercase letters, digits or dashes.'
  return groups.some(g => g.key === key) ? 'That group key is taken.' : null
}

// A change to a note should not revert a pool change another operator made
// while the dialog was open. Leave unchanged fields out of the patch.
export function placementChanges(
  group: PlacementGroup,
  next: {
    name: string
    note: string
    prefer: string[]
    require: string[]
    store?: string | null
    apps_db?: string | null
    realtime: 'own' | 'shared'
  }
) {
  return {
    ...(next.store !== undefined && next.store !== (group.store ?? null) && { store: next.store }),
    ...(next.apps_db !== undefined &&
      next.apps_db !== (group.apps_db ?? null) && { apps_db: next.apps_db }),
    ...(next.name !== group.name && { name: next.name }),
    ...(next.note !== (group.note ?? '') && { note: next.note }),
    ...(next.realtime !== (group.realtime ?? 'shared') && { realtime: next.realtime }),
    ...(next.require.join() !== (group.require ?? []).join() && { require: next.require }),
    ...(next.prefer.join() !== (group.prefer ?? []).join() && { prefer: next.prefer }),
  }
}

export function realtimeState(group: PlacementGroup) {
  if (group.realtime === 'own' && group.effective_realtime === 'shared')
    return 'Own realtime stream requested. Using the shared stream now.'
  return group.effective_realtime === 'own' ? 'Own realtime stream' : 'Shared realtime stream'
}
