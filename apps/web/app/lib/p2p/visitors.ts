import { jsonText } from './canonical'
import { answer, core } from './core_load'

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

export const parseVisitors = (raw: unknown): RoomVisitors =>
  answer(core().parseVisitors(jsonText(raw)))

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
  const made = core().visitorsContent(
    current === null ? undefined : jsonText(current),
    JSON.stringify(change)
  )
  return made === undefined ? null : answer(made)
}
