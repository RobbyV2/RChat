// The invite rules hosted servers and P2P rooms share (`rchat_place::invites`, through the module
// `perms.ready()` loads): lifetimes and use limits, which of your links the dialog shows again,
// when a link stops with its maker, pauses, custom codes and where a link lands. Times are in
// seconds.

import { sharedRules } from './perms'
import {
  arr,
  choice,
  int,
  lit,
  nullable,
  num,
  obj,
  opt,
  parseJson,
  str,
  union,
  type Schema,
} from './schema'

export type InviteSide = 'hosted' | 'p2p'

export interface Lifetime {
  label: string
  // Null: never ends.
  secs: number | null
}

export interface InviteChoices {
  lifetimes: Lifetime[]
  // The index of the lifetime a new link takes.
  defaultLifetime: number
  // Null: no limit.
  uses: (number | null)[]
}

const unreadable = () => new Error('The invite rules could not be read')

const read = <T>(text: string, schema: Schema<T>): T => {
  const r = parseJson(text, schema)
  if (!r.ok) throw unreadable()
  return r.value
}

const CHOICES = obj({
  choices: arr(obj({ label: str(), secs: nullable(int()) })),
  default: int(),
  uses: arr(nullable(int())),
})

export const inviteChoices = (side: InviteSide): InviteChoices => {
  const c = read(sharedRules().place_invite_lifetimes(side), CHOICES)
  return { lifetimes: c.choices, defaultLifetime: c.default, uses: c.uses }
}

export type MakerState =
  { kind: 'member'; mayInvite: boolean } | { kind: 'gone' } | { kind: 'not_named' }

export type Stop = 'maker_left' | 'maker_cant_invite'

export const inviteStopped = (m: MakerState): Stop | null =>
  (sharedRules().place_invite_stopped(m.kind, m.kind === 'member' && m.mayInvite) as
    Stop | undefined) ?? null

export interface OwnLink {
  id: number
  expires_at: number | null
  max_uses: number | null
  uses: number
  // The landing's id as text.
  channel: string | null
  guests_only: boolean
  live: boolean
}

// The id of the link of `rows` the invite dialog shows again for `channel`, or null.
export const reusableLink = (rows: readonly OwnLink[], channel: string | null, now: number) =>
  sharedRules().place_invite_reusable(JSON.stringify(rows), channel ?? undefined, now) ?? null

export const PAUSE_HOURS = [1, 6, 24] as const
export const PAUSE_CHOICES = [
  ...PAUSE_HOURS.map(hours => ({ hours, label: hours === 1 ? '1 hour' : `${hours} hours` })),
  { hours: null, label: 'Until I resume' },
]
export const INVITES_PAUSED = "This server isn't accepting new members right now."

// When a pause asked for now ends (null: until resumed), or undefined for hours that are no
// choice.
export const pauseUntil = (hours: number | null, now: number): number | null | undefined => {
  const r = read(
    sharedRules().place_invite_pause_until(hours ?? undefined, now),
    obj({ until: opt(nullable(num())) })
  )
  return r.until
}

export const invitesPaused = (at: number | null, until: number | null, now: number) =>
  sharedRules().place_invite_paused(at ?? undefined, until ?? undefined, now)

// A pause as a room's `joins` register keeps it: `{p: true, until?}` (ms) paused, else not.
export interface RoomPause {
  // Null: until resumed.
  until: number | null
}

const PAUSED = obj({ p: lit(true), until: opt(int({ min: 1 })) })

// Unknown register fields are preserved by writers. A malformed pause leaves joining open.
export const parseRoomPause = (raw: unknown): RoomPause | null => {
  const result = PAUSED.parse(raw)
  return result.ok ? { until: result.value.until ?? null } : null
}

// Whether a room's pause holds at `now` (ms).
export const roomPaused = (pause: RoomPause | null, now: number) =>
  pause !== null && invitesPaused(0, pause.until, now)

// The register's content for a pause until `until` (ms; null until resumed), or for resuming,
// keeping the fields it does not change.
export const roomPauseContent = (
  current: Record<string, unknown> | null,
  pause: RoomPause | null
): Record<string, unknown> => {
  const out: Record<string, unknown> = { ...(current ?? {}), p: pause !== null }
  if (pause && pause.until !== null) out.until = pause.until
  else delete out.until
  return out
}

export type CodeWhy = 'short' | 'long' | 'chars' | 'dashes' | 'reserved'

const CODE = union(
  obj({ code: str() }),
  obj({ why: choice('short', 'long', 'chars', 'dashes', 'reserved'), text: str() })
)

export const customCode = (raw: string): { code: string } | { why: CodeWhy; text: string } =>
  read(sharedRules().place_invite_custom_code(raw), CODE)

// The channel a link lands in, or null for the server's default landing.
export const inviteLanding = (channel: string | null, viewable: boolean) =>
  sharedRules().place_invite_landing(channel ?? undefined, viewable) ?? null
