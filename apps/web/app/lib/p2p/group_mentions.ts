import { sharedRules } from '../perms'
import { arr, bool, choice, obj, parseJson, str } from '../schema'
import type { GroupKind } from '../types'
import type { NamedGroup } from '../group_pings'

export const ROLE_MENTIONS_MAX = 20

export interface MentionRole {
  id: string
  name: string
  mentionable: boolean
}

export interface PeerGroups {
  everyone: boolean
  here: boolean
  roles: string[]
}

// Each device's bounded, sealed inbox recounts new groups against current membership
// and notification settings. Existing @everyone-only messages retain their room counter.
export const countedInRoom = (groups?: PeerGroups) =>
  !groups || (!groups.here && !groups.roles.length)

// The display worker returns only the signed role ids the author could mention at this
// event, with their names then. The message body stays with its encrypted storage.
export interface GroupRights {
  here: boolean
  roles: MentionRole[]
}

export type PeerGroupMention = NamedGroup<string>

const GROUPS = obj({ everyone: bool, here: bool, roles: arr(str(), { max: ROLE_MENTIONS_MAX }) })
const KINDS = arr(choice('everyone', 'here', 'role'))

export function readGroups(value: unknown): PeerGroups | undefined {
  if (value === undefined) return
  const read = GROUPS.parse(value)
  if (!read.ok || signedRoles(read.value.roles).length !== read.value.roles.length) return
  return read.value
}

export const groupTargets = (
  text: string,
  mass: boolean,
  anyRole: boolean,
  roles: MentionRole[]
): PeerGroups => {
  if (!text.includes('@')) return { everyone: false, here: false, roles: [] }
  const value = sharedRules().content_group_select(
    text,
    mass,
    anyRole,
    JSON.stringify(roles),
    ROLE_MENTIONS_MAX
  )
  const read = parseJson(value, GROUPS)
  if (!read.ok) throw new Error('The group mention rules could not be read')
  return read.value
}

export function signedRoles(value: unknown): string[] {
  if (!Array.isArray(value) || value.length > ROLE_MENTIONS_MAX) return []
  return [
    ...new Set(
      value.filter(
        (id): id is string => typeof id === 'string' && id.length > 0 && id.length <= 128
      )
    ),
  ]
}

// The declared group also has to appear in the signed text. Personal mentions keep their
// independent identity and petname rules.
export function shownGroups(
  text: string,
  rights: GroupRights | undefined,
  everyone: boolean
): PeerGroups {
  if (!rights && !everyone) return { everyone: false, here: false, roles: [] }
  const groups = groupTargets(text, true, true, rights?.roles ?? [])
  return {
    everyone: everyone && groups.everyone,
    here: rights?.here === true && groups.here,
    roles: groups.roles,
  }
}

export const groupRows = (groups: PeerGroups): PeerGroupMention[] => [
  ...(groups.everyone ? [{ kind: 'everyone' as const, role_id: null }] : []),
  ...(groups.here ? [{ kind: 'here' as const, role_id: null }] : []),
  ...groups.roles.map(role_id => ({ kind: 'role' as const, role_id })),
]

export function addressedGroups(groups: PeerGroups, online: boolean, mine: string[]): GroupKind[] {
  if (!groups.everyone && !groups.here && !groups.roles.length) return []
  const raw = sharedRules().content_group_addresses(
    JSON.stringify(groups),
    online,
    JSON.stringify(mine)
  )
  const read = parseJson(raw, KINDS)
  if (!read.ok) throw new Error('The addressed group mentions could not be read')
  return read.value
}
