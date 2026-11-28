// How people join a hosted server or a P2P room, shared by both: the four modes with their
// words, the rules from `rchat_place::join` (through the module `perms.ready()` loads), and a
// room's `join_mode` register with its password.

import { argon2idAsync } from '@noble/hashes/argon2.js'
import { sha256 } from '@noble/hashes/sha2.js'
import type { JoinMode } from './api/gen'
import { isRecord } from './bytes'
import { b64u, bytesOf, fromB64u, randomBytes, utf8 } from './p2p/canonical'
import { sharedRules } from './perms'

export type { JoinMode }

export interface JoinChoice {
  value: JoinMode
  label: string
  // What it means, on each side.
  hosted: string
  p2p: string
}

export const JOIN_CHOICES: readonly JoinChoice[] = [
  {
    value: 'name',
    label: 'Anyone',
    hosted: 'Anyone who knows the server name can join.',
    p2p: 'Anyone with the server link can join while a member who lets people in is online.',
  },
  {
    value: 'invite',
    label: 'Invite only',
    hosted: 'People join with an invite link or a password the managers make.',
    p2p: 'People join with an invite code, or when a member invites a contact.',
  },
  {
    value: 'password',
    label: 'Password',
    hosted: 'People join with the server name and its password.',
    p2p: 'Anyone with the server link and its password can join.',
  },
  {
    value: 'closed',
    label: 'Closed',
    hosted: 'Nobody new can join. Members stay.',
    p2p: 'Nobody new can join. Members stay. Invite codes stop working.',
  },
]

export type JoinProof = 'none' | 'code' | 'password' | 'contact'

export const joinAdmits = (mode: JoinMode, proof: JoinProof) =>
  sharedRules().place_join_admits(mode, proof)

export const joinListable = (mode: JoinMode) => sharedRules().place_join_listable(mode)

// What switching from `from` to `to` does besides the mode.
export const joinSwitch = (from: JoinMode, to: JoinMode) => {
  const bits = sharedRules().place_join_switch(from, to)
  return { revokeCodes: (bits & 1) !== 0, standingLink: (bits & 2) !== 0 }
}

// A room's password as its register keeps it: the KDF settings and the hash of the key it makes.
export interface RoomPassword {
  salt: string
  m: number
  t: number
  p: number
  h: string
}

export interface RoomJoin {
  mode: JoinMode
  // Listed in the instance's server search (for `name` and `password` rooms).
  listed: boolean
  pw: RoomPassword | null
}

// A room that never set a mode: people join with codes and contact invites.
export const ROOM_JOIN: RoomJoin = { mode: 'invite', listed: false, pw: null }

const MODES: readonly JoinMode[] = ['name', 'invite', 'password', 'closed']

// The KDF a new room password takes, and the most a register may ask of a joiner's device.
export const ROOM_KDF = { m: 19_456, t: 2, p: 1 }
const KDF_MAX = { m: 65_536, t: 4, p: 4 }

const int = (x: unknown, max: number) =>
  typeof x === 'number' && Number.isSafeInteger(x) && x >= 1 && x <= max ? x : null

const parsePassword = (raw: unknown): RoomPassword | null => {
  if (!isRecord(raw)) return null
  const m = int(raw.m, KDF_MAX.m)
  const t = int(raw.t, KDF_MAX.t)
  const p = int(raw.p, KDF_MAX.p)
  if (m === null || t === null || p === null || m < 8 * p) return null
  if (bytesOf(raw.salt, 16) === null || bytesOf(raw.h, 32) === null) return null
  return { salt: raw.salt as string, m, t, p, h: raw.h as string }
}

// The `join_mode` register at display: each field on its own, a malformed or unknown one as the
// default. A password room without a readable password lets nobody in by password.
export const parseRoomJoin = (raw: unknown): RoomJoin => {
  if (!isRecord(raw)) return ROOM_JOIN
  const mode = MODES.find(m => m === raw.mode) ?? ROOM_JOIN.mode
  return { mode, listed: raw.listed === true, pw: parsePassword(raw.pw) }
}

export type RoomJoinChange = { mode?: JoinMode; listed?: boolean; pw?: RoomPassword | null }

// The register's content after `change`, keeping every field it does not change, those a newer
// app wrote included.
export const roomJoinContent = (
  current: Record<string, unknown> | null,
  change: RoomJoinChange
): Record<string, unknown> => {
  const out: Record<string, unknown> = { ...(current ?? {}) }
  if (change.mode !== undefined) out.mode = change.mode
  if (change.listed !== undefined) out.listed = change.listed
  if (change.pw !== undefined) {
    if (change.pw === null) delete out.pw
    else out.pw = change.pw
  }
  return out
}

// The key `password` makes with the room's KDF settings: what a joiner sends.
export const roomPasswordKey = (password: string, pw: Omit<RoomPassword, 'h'>) =>
  argon2idAsync(utf8(password.normalize('NFC')), fromB64u(pw.salt), {
    m: pw.m,
    t: pw.t,
    p: pw.p,
    dkLen: 32,
  })

const hashOf = (key: Uint8Array) => b64u(sha256(key))

// A new room password: what the register keeps.
export const makeRoomPassword = async (password: string): Promise<RoomPassword> => {
  const salt = b64u(randomBytes(16))
  const kdf = { salt, ...ROOM_KDF }
  return { ...kdf, h: hashOf(await roomPasswordKey(password, kdf)) }
}

// Whether `key` is the one the room's password makes.
export const keyMatches = (key: Uint8Array, pw: RoomPassword) => {
  const a = hashOf(key)
  let diff = a.length ^ pw.h.length
  for (let i = 0; i < Math.min(a.length, pw.h.length); i++)
    diff |= a.charCodeAt(i) ^ pw.h.charCodeAt(i)
  return diff === 0
}

// The shortest password a room takes.
export const ROOM_PASSWORD_MIN = 8
