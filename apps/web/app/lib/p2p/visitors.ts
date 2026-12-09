import { isKeyId } from './keys'
import { anything, arr, guarded, obj } from '../schema'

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

const bridgeList = arr(guarded(isKeyId, 'a key id'), { max: BRIDGES_MAX })

// Each field is read on its own, so a malformed one leaves only itself off.
const visitorsDoc = obj({
  bridges: anything.optional(),
  read: anything.optional(),
  chat: anything.optional(),
  voice: anything.optional(),
  members: anything.optional(),
})

const bridgesOf = (raw: unknown): string[] => {
  const read = bridgeList.parse(raw)
  return read.ok ? [...new Set(read.value)] : []
}

export const parseVisitors = (raw: unknown): RoomVisitors => {
  const read = visitorsDoc.parse(raw)
  if (!read.ok) return NO_VISITORS
  const { bridges, read: reads, chat, voice, members } = read.value
  return {
    bridges: bridgesOf(bridges),
    read: reads === true,
    chat: chat === true,
    voice: voice === true,
    members: members !== false,
  }
}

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
