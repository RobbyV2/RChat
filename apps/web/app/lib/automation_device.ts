import { arr, bool, jsonOr, lit, obj, opt, record, str } from './schema'

// "Run automations on this device": per account and P2P identity, and per P2P server, whether
// this device carries out the server's automations, whose automations it agreed to run, and the
// automations it leaves to other devices. Hosted servers run theirs on the instance.

export const AUTHORS_MAX = 100
export const OFF_MAX = 100
export const ROOMS_MAX = 500

export interface RoomRun {
  // null until the member chooses: then on where they hold Manage server or Manage roles.
  on: boolean | null
  // Authors whose automations this device runs.
  authors: string[]
  // Authors asked who said no: they aren't asked again.
  declined: string[]
  // Automations this device leaves to other devices, by doc id.
  off: string[]
}

export interface DeviceRuns {
  v: 1
  rooms: Record<string, RoomRun>
}

export const NO_RUNS: DeviceRuns = { v: 1, rooms: {} }

// The key of a server's onboarding among its automations: no doc id has a colon.
export const ONBOARDING_RUN = 'onboarding:'

// The key of a server's role memory among its automations.
export const ROLE_MEMORY_RUN = 'role_memory:'

const ids = (max: number) => arr(str({ min: 1, max: 64 }), { max })

const roomRun = obj({
  on: opt(bool),
  authors: opt(ids(AUTHORS_MAX)),
  declined: opt(ids(AUTHORS_MAX)),
  off: opt(ids(OFF_MAX)),
})

const stored = obj({ v: lit(1), rooms: record(roomRun, { max: ROOMS_MAX }) })

const EMPTY_ROOM: RoomRun = { on: null, authors: [], declined: [], off: [] }

// What is stored, read defensively: anything unreadable reads as nothing chosen yet.
export const parseRuns = (raw: string | null): DeviceRuns => {
  const read = jsonOr(raw, stored, null)
  if (!read) return NO_RUNS
  const rooms: Record<string, RoomRun> = {}
  for (const [room, r] of Object.entries(read.rooms))
    rooms[room] = {
      on: r.on ?? null,
      authors: r.authors ?? [],
      declined: r.declined ?? [],
      off: r.off ?? [],
    }
  return { v: 1, rooms }
}

const bare = (r: RoomRun) =>
  r.on === null && !r.authors.length && !r.declined.length && !r.off.length

export const runsText = (d: DeviceRuns): string | null => {
  const rooms = Object.fromEntries(
    Object.entries(d.rooms)
      .filter(([, r]) => !bare(r))
      .map(([room, r]) => [
        room,
        {
          ...(r.on === null ? {} : { on: r.on }),
          ...(r.authors.length ? { authors: r.authors } : {}),
          ...(r.declined.length ? { declined: r.declined } : {}),
          ...(r.off.length ? { off: r.off } : {}),
        },
      ])
  )
  return Object.keys(rooms).length ? JSON.stringify({ v: 1, rooms }) : null
}

export const roomRunOf = (d: DeviceRuns, room: string): RoomRun => d.rooms[room] ?? EMPTY_ROOM

// Whether this device runs the server's automations: the member's choice, else on where they
// hold Manage server or Manage roles.
export const runsHere = (d: DeviceRuns, room: string, manages: boolean) =>
  roomRunOf(d, room).on ?? manages

const change = (d: DeviceRuns, room: string, f: (r: RoomRun) => RoomRun): DeviceRuns => {
  const next = f(roomRunOf(d, room))
  const rooms = { ...d.rooms, [room]: next }
  if (Object.keys(rooms).length > ROOMS_MAX) return d
  return { v: 1, rooms }
}

const add = (list: string[], x: string, max: number) =>
  list.includes(x) || list.length >= max ? list : [...list, x]

const without = (list: string[], x: string) => list.filter(y => y !== x)

export const setRunsHere = (d: DeviceRuns, room: string, on: boolean) =>
  change(d, room, r => ({ ...r, on }))

export const consent = (d: DeviceRuns, room: string, author: string) =>
  change(d, room, r => ({
    ...r,
    authors: add(r.authors, author, AUTHORS_MAX),
    declined: without(r.declined, author),
  }))

export const decline = (d: DeviceRuns, room: string, author: string) =>
  change(d, room, r => ({
    ...r,
    authors: without(r.authors, author),
    declined: add(r.declined, author, AUTHORS_MAX),
  }))

export const setAutomation = (d: DeviceRuns, room: string, id: string, on: boolean) =>
  change(d, room, r => ({ ...r, off: on ? without(r.off, id) : add(r.off, id, OFF_MAX) }))

// What this device does about automations saved by `authors` (`automation`: the doc id, or
// `ONBOARDING_RUN`): run them; not, because the setting is off or the automation is left to
// other devices; or ask the authors it hasn't asked yet first. A member's own automations need no
// asking.
export type Decision =
  | { run: true }
  | { run: false; why: 'off' | 'excepted' | 'declined' }
  | { run: false; why: 'ask'; ask: string[] }

export const decide = (
  d: DeviceRuns,
  room: string,
  q: { me: string; manages: boolean; authors: readonly string[]; automation: string }
): Decision => {
  const r = roomRunOf(d, room)
  if (!runsHere(d, room, q.manages)) return { run: false, why: 'off' }
  if (r.off.includes(q.automation)) return { run: false, why: 'excepted' }
  const others = [...new Set(q.authors)].filter(a => a !== q.me && !r.authors.includes(a))
  if (!others.length) return { run: true }
  const ask = others.filter(a => !r.declined.includes(a))
  return ask.length ? { run: false, why: 'ask', ask } : { run: false, why: 'declined' }
}

export const CONSENT_TITLE = 'Run automations on this device?'
