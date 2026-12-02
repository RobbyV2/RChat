import { isRecord } from '../bytes'
import { isKeyId } from './keys'

// Who outside a room may see or join in it, as its `visitors` register holds it: the bridges it
// is published through (the identities of instance-run member devices) and what visitors may do
// there. A register nobody wrote, or a malformed field, leaves that field off.

export const BRIDGES_MAX = 4

export interface RoomVisitors {
  // The identities of the bridges the room is published through.
  bridges: string[]
  // Visitors read, guests send text, guests join voice channels.
  read: boolean
  chat: boolean
  voice: boolean
  // Visitors see how many members the room has. On unless the room turned it off.
  members: boolean
}

export const NO_VISITORS: RoomVisitors = {
  bridges: [],
  read: false,
  chat: false,
  voice: false,
  members: true,
}

const bridgesOf = (raw: unknown): string[] => {
  if (!Array.isArray(raw) || raw.length > BRIDGES_MAX) return []
  const out: string[] = []
  for (const ik of raw) {
    if (typeof ik !== 'string' || !isKeyId(ik)) return []
    if (!out.includes(ik)) out.push(ik)
  }
  return out
}

export const parseVisitors = (raw: unknown): RoomVisitors =>
  isRecord(raw)
    ? {
        bridges: bridgesOf(raw.bridges),
        read: raw.read === true,
        chat: raw.chat === true,
        voice: raw.voice === true,
        members: raw.members !== false,
      }
    : NO_VISITORS

// The listed bridges that are members of the room now. A bridge that left (its instance ended
// the publication) stays listed until a manager stops publishing, and serves nothing.
export const bridgesIn = (
  visitors: RoomVisitors,
  members: Readonly<Record<string, { m?: unknown } | undefined>> | undefined
): string[] => visitors.bridges.filter(ik => members?.[ik]?.m === 'join')

export const VISITORS_FULL_TEXT = `A server is published through at most ${BRIDGES_MAX} bridges`

export type VisitorsChange = Partial<Omit<RoomVisitors, 'bridges'>> & {
  // A bridge to list, and one to take off the list.
  publish?: string
  unpublish?: string
}

// The register's content after `change`, with the fields it does not change; null when the
// change lists more bridges than a room may.
export const visitorsContent = (
  current: Record<string, unknown> | null,
  change: VisitorsChange
): Record<string, unknown> | null => {
  const now = parseVisitors(current)
  const { publish, unpublish, ...flags } = change
  const bridges = now.bridges.filter(ik => ik !== unpublish && ik !== publish)
  if (publish !== undefined) bridges.push(publish)
  if (bridges.length > BRIDGES_MAX) return null
  return {
    ...(current ?? {}),
    bridges,
    read: flags.read ?? now.read,
    chat: flags.chat ?? now.chat,
    voice: flags.voice ?? now.voice,
    members: flags.members ?? now.members,
  }
}
