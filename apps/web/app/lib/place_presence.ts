// Whether a connected member shows online in a server: the rule shared with the instance
// (`crates/place` presence, in the module `perms.ready()` loads). Hosted servers and P2P servers
// read it the same way.

import { sharedRules } from './perms'
import { jsonObject, jsonOr } from './schema'

// `default` follows the account's Appear offline setting.
export type StatusChoice = 'default' | 'online' | 'offline'

export const STATUS_CHOICES: readonly StatusChoice[] = ['default', 'online', 'offline']

export const statusChoice = (value: unknown): StatusChoice =>
  value === 'online' || value === 'offline' ? value : 'default'

// What decides: the account's setting, or the server whatever that says.
export type Showing = 'account' | 'always' | 'never'

const SHOWING: readonly Showing[] = ['account', 'always', 'never']

export interface PlacePresence {
  showing: Showing
  // Whether the member shows online there while connected.
  shown: boolean
}

// `canHide`: whether the server lets its members appear offline.
export const placePresence = (
  canHide: boolean,
  choice: StatusChoice,
  appearOffline: boolean
): PlacePresence => {
  const packed = sharedRules().place_presence(canHide, choice, appearOffline)
  return { shown: (packed & 1) === 1, showing: SHOWING[packed >> 1] ?? 'account' }
}

export const STATUS_LABELS: Record<StatusChoice, string> = {
  default: 'Default',
  online: 'Online',
  offline: 'Appear offline',
}

export const FORCED_ONLINE = 'Forced online by server'
export const FORCED_ONLINE_NOTE = "This server shows you online while you're connected"

// The choices kept on this device for the P2P servers of one identity:
// { v: 1, rooms: { <room>: 'online' | 'offline' } }. A room it does not name follows the default.
export type StoredChoices = Record<string, 'online' | 'offline'>

export const parseStoredChoices = (raw: string | null): StoredChoices => {
  const doc = jsonOr(raw, jsonObject, null)
  if (doc?.v !== 1) return {}
  const rooms = doc.rooms
  if (typeof rooms !== 'object' || rooms === null || Array.isArray(rooms)) return {}
  const out: StoredChoices = {}
  for (const [room, choice] of Object.entries(rooms))
    if (choice === 'online' || choice === 'offline') out[room] = choice
  return out
}

export const withStoredChoice = (
  choices: StoredChoices,
  room: string,
  choice: StatusChoice
): StoredChoices => {
  const { [room]: _was, ...rest } = choices
  return choice === 'default' ? rest : { ...rest, [room]: choice }
}

export const storedChoicesDoc = (choices: StoredChoices): string | null =>
  Object.keys(choices).length ? JSON.stringify({ v: 1, rooms: choices }) : null
