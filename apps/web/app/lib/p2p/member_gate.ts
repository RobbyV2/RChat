// The Member-role gate of a P2P server. A P2P server has no pending state, so onboarding gates
// by a role: Member holds View channels and Send messages, everyone already in the server gets
// it first, and only then @everyone loses the two bits everywhere but the waiting rooms (only
// Send messages where people who wait read everything everyone reads). The
// steps are ordinary ACL ops of the device that runs them, so a run can stop anywhere and the
// next one goes on from what the server shows.
import { isRecord } from '../bytes'
import { EVERYONE, P } from './acl/rules'
import type { Summary } from './acl/summary'

export const GATE_BITS = P.ViewChannel | P.SendMessages
// The subject of a channel's rule for @everyone.
const EVERYONE_RULE = `r:${EVERYONE}`

export interface GateSetup {
  // The role that lets members in; null makes one called `name`.
  role: string | null
  name: string
  // Channels people who are not let in yet still view, and whether they may send there.
  waitingRooms: string[]
  talk: boolean
}

// Identities that post for visitors (the widget bridge). They never get the role, so visitors
// can't pass the gate through them.
export const bridgesOf = (s: Summary): string[] => {
  const held = isRecord(s.visitors) ? s.visitors.bridges : undefined
  return Array.isArray(held) ? held.filter((ik): ik is string => typeof ik === 'string') : []
}

export interface GatePlan {
  // The role, once it exists.
  role: string | null
  // Members who still need the role, in a fixed order. Owners never do, nor does anyone whose
  // other roles already hold both bits.
  give: string[]
  // How many members the gate covers: those it leaves in and those who still need the role.
  total: number
  // The waiting rooms whose @everyone rule is not written yet.
  rooms: string[]
  // The bits @everyone still holds that the gate takes away.
  everyone: number
  done: boolean
}

const roomRule = (talk: boolean) => (talk ? GATE_BITS : P.ViewChannel)

// What @everyone loses: with waiting rooms both bits (people who wait see only those rooms),
// without them only Send messages (people who wait read what everyone reads).
export const takenBits = (setup: Pick<GateSetup, 'waitingRooms'>) =>
  setup.waitingRooms.length ? GATE_BITS : P.SendMessages

// What is left to do for `setup` in the server `s` shows now.
export const gatePlan = (s: Summary, setup: GateSetup): GatePlan => {
  const role = setup.role !== null && s.roles[setup.role] ? setup.role : null
  const skip = new Set(bridgesOf(s))
  const members = Object.entries(s.members)
    .filter(([ik, m]) => m.m === 'join' && !skip.has(ik))
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
  const owners = new Set(s.owners)
  const holds = (roles: string[]) =>
    roles.reduce((bits, r) => bits | (s.roles[r]?.bits ?? 0), 0) & GATE_BITS
  const give = members
    .filter(
      ([ik, m]) =>
        !owners.has(ik) &&
        (role === null || !m.roles.includes(role)) &&
        holds(m.roles.filter(r => r !== role)) !== GATE_BITS
    )
    .map(([ik]) => ik)
  const want = roomRule(setup.talk)
  const rooms = setup.waitingRooms.filter(ch => {
    const rule = s.overwrites[ch]?.[EVERYONE_RULE]
    return s.channels[ch] !== undefined && (rule?.allow ?? 0) !== want
  })
  const everyone = s.everyone & takenBits(setup)
  const bits = role === null ? 0 : (s.roles[role]?.bits ?? 0) & GATE_BITS
  return {
    role,
    give,
    total: members.length,
    rooms,
    everyone,
    done:
      role !== null &&
      bits === GATE_BITS &&
      give.length === 0 &&
      rooms.length === 0 &&
      everyone === 0,
  }
}

// What the gate needs of a device's P2P servers.
export interface GateHost {
  sumOf(room: string): Summary
  readonly roles: {
    createRole(
      room: string,
      role: { name: string; color: number | null; bits: number }
    ): Promise<string>
    setRoleBit(room: string, role: string, bit: number, on: boolean): Promise<unknown>
    grandfatherRole(room: string, ik: string, role: string): Promise<unknown>
  }
  setOverwrite(
    room: string,
    ch: string,
    subj: string,
    allow: number,
    deny: number
  ): Promise<unknown>
}

export interface GateProgress {
  // Members the gate leaves in so far, of `total`.
  given: number
  total: number
  // Members this device could not give the role (it does not outrank them). The setup waits
  // for someone who can.
  blocked: string[]
  done: boolean
}

// Keep each run within the allowance for signed role assignments. Both the initial
// gate setup and subsequent admissions can resume from the current signed state.
export const gateBatch = (members: string[], batch = 50) =>
  members.slice(0, Math.max(0, Math.min(50, batch)))

// One run of the gate's setup: makes the role, gives it to at most `batch` more members, and
// once nobody is left without it writes the waiting rooms' rules and takes the bits from
// @everyone, never before. A caller keeps `batch` inside what the server's rate limits leave it and runs
// again later while `done` is false. Returns the role and where the setup stands.
export async function runGate(
  host: GateHost,
  room: string,
  setup: GateSetup,
  batch: number,
  onProgress?: (p: GateProgress) => void
): Promise<{ role: string } & GateProgress> {
  let plan = gatePlan(host.sumOf(room), setup)
  const role =
    plan.role ??
    (await host.roles.createRole(room, { name: setup.name, color: null, bits: GATE_BITS }))
  const blocked: string[] = []
  const at = (): GateProgress => {
    plan = gatePlan(host.sumOf(room), { ...setup, role })
    return {
      given: plan.total - plan.give.length,
      total: plan.total,
      blocked: [...blocked],
      done: plan.done,
    }
  }
  at()
  const held = host.sumOf(room).roles[role]?.bits ?? 0
  for (const bit of [P.ViewChannel, P.SendMessages])
    if ((held & bit) === 0) await host.roles.setRoleBit(room, role, bit, true)
  for (const ik of gateBatch(plan.give, batch)) {
    await host.roles.grandfatherRole(room, ik, role).catch(() => blocked.push(ik))
    onProgress?.(at())
  }
  if (at().given < plan.total) return { role, ...at() }
  const allow = roomRule(setup.talk)
  for (const ch of plan.rooms) await host.setOverwrite(room, ch, EVERYONE_RULE, allow, 0)
  for (const bit of [P.SendMessages, P.ViewChannel])
    if ((takenBits(setup) & bit) !== 0 && (host.sumOf(room).everyone & bit) !== 0)
      await host.roles.setRoleBit(room, EVERYONE, bit, false)
  const end = at()
  onProgress?.(end)
  return { role, ...end }
}
