// The Member-role gate of a P2P server. A P2P server has no pending state, so onboarding gates
// by a role: Member holds View channels and Send messages, everyone already in the server gets
// it first, and only then @everyone loses the two bits everywhere but the waiting rooms (only
// Send messages where people who wait read everything everyone reads). The
// steps are ordinary ACL ops of the device that runs them, so a run can stop anywhere and the
// next one goes on from what the server shows.
import { isRecord } from '../bytes'
import { answer, core } from './core_load'
import { ServerAuthorityDenied } from './server/types'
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

const roster = (s: Summary, only?: string) =>
  JSON.stringify({
    owners: s.owners,
    bridges: bridgesOf(s),
    members: (only === undefined ? Object.keys(s.members) : [only]).map(ik => {
      const m = s.members[ik]
      return [ik, m?.m === 'join', m?.roles ?? []]
    }),
  })

export const waitingMembers = (s: Summary, role: string): string[] =>
  answer(core().serverWaiting(roster(s), role))

// Under the room lock, a queued assignment only needs to read one identity.
export const stillWaiting = (s: Summary, role: string, ik: string): boolean =>
  answer<string[]>(core().serverWaiting(roster(s, ik), role)).length === 1

// What is left to do for the setup given the current server summary.
const planFor = (
  s: Summary,
  setup: Pick<GateSetup, 'role' | 'waitingRooms' | 'talk'>,
  only?: string
): GatePlan =>
  answer(
    core().serverMemberPlan(
      roster(s, only),
      JSON.stringify({
        role: setup.role,
        roles: Object.fromEntries(Object.entries(s.roles).map(([r, row]) => [r, row.bits])),
        everyone: s.everyone,
        talk: setup.talk,
        rooms: setup.waitingRooms.map(ch => [
          ch,
          s.channels[ch] === undefined ? null : (s.overwrites[ch]?.[EVERYONE_RULE]?.allow ?? 0),
        ]),
      })
    )
  )

export const gatePlan = (s: Summary, setup: GateSetup) => planFor(s, setup)

export const needsGrant = (s: Summary, role: string, ik: string) =>
  !!s.roles[role] && planFor(s, { role, waitingRooms: [], talk: false }, ik).give.length === 1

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
  members.slice(0, Math.max(0, Math.min(core().serverAdmissionBatch(), batch)))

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
    try {
      await host.roles.grandfatherRole(room, ik, role)
    } catch (error) {
      if (!(error instanceof ServerAuthorityDenied)) throw error
      blocked.push(ik)
    }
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
