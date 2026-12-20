import { expect, test } from 'bun:test'
import { ADMIN_RANK, ALL, P, RULES_VERSION, type AclContent } from '../p2p/acl/rules'
import { emptySummary, type Summary } from '../p2p/acl/summary'
import { core } from '../p2p/core_load'
import type { RoomRecord } from '../p2p/db'
import { LOCAL } from '../p2p/limits'
import { serverView, type RtView, type ViewEnv } from '../p2p/server/views'

// Admit in reverse order so each of the three pages has its keys in a different order
// from the input. Reuse the real room runtime key across updates.
function room() {
  const s = emptySummary()
  s.rules = RULES_VERSION
  s.creator = 'm0'
  s.owners = ['m0']
  s.roles.member = { pos: 3, bits: 0, name: 'Member' }
  s.roles.other = { pos: 1, bits: 0, name: 'Other' }
  for (let i = 120; i >= 0; i--)
    s.members['m' + i] = {
      m: 'join',
      rank: [i ? -1 : Infinity, ''],
      roles: i % 2 ? ['member'] : [],
      devs: [],
      perms: i ? 0 : ALL,
      profile: null,
      joinTs: i,
    }
  const rt: { -readonly [K in keyof RtView]: RtView[K] } = {
    mods: [],
    reached: [],
    reapply: [],
    joinWait: null,
    conflict: false,
    migrateDiff: null,
    queue: new (core().ServerQueue)(),
    card: null,
    roster: null,
  }
  const online = new Set<string>()
  const env: ViewEnv = {
    me: 'm0',
    online: () => online,
    name: ik => ik,
    contact: () => false,
    trying: () => false,
    readOnly: () => null,
    frozen: () => false,
    voice: () => ({}),
    syncing: () => false,
    lim: LOCAL,
    now: () => 1000,
  }
  const r = { missing: [], lastSeq: 0, full: false } as unknown as RoomRecord
  const view = (summary: Summary = s) => serverView('room', r, summary, rt, env)
  return { s, rt, env, online, view }
}

test('server view pages preserve order and reuse every unchanged row', () => {
  const { rt, online, view, s } = room()
  try {
    const before = view()
    expect(before.members.map(m => m.ik)).toEqual(Array.from({ length: 121 }, (_, i) => 'm' + i))
    const same = view()
    for (const key of [
      'members',
      'channels',
      'categories',
      'roles',
      'separators',
      'voice',
    ] as const)
      expect(same[key]).toBe(before[key])
    online.add('m72')
    const after = view()
    expect(after.online).toBe(1)
    expect(before.members[72].online).toBe(false)
    expect(after.members[72].online).toBe(true)
    expect(after.members.filter((m, i) => m !== before.members[i]).map(m => m.ik)).toEqual(['m72'])
    expect(after.roles).toBe(before.roles)
    const members = { ...s.members }
    delete members.m1
    members.m120 = { ...members.m120, joinTs: 1, roles: ['member'] }
    const changed = view({ ...s, members })
    expect(changed.members).toHaveLength(120)
    expect(changed.members[1]).toMatchObject({ ik: 'm120', top: 'member' })
    expect(changed.members[72]).toBe(after.members[72])
    expect(changed.members.at(-1)).toBe(after.members[119])
    expect(changed.roles).toBe(after.roles)
  } finally {
    rt.queue.free()
  }
})

test('roster changes hide unadmitted members and remove their contributions to counts', () => {
  const { rt, online, view } = room()
  try {
    online.add('m101')
    online.add('m120')
    const before = view()
    expect(before.joined).toBe(121)
    expect(before.online).toBe(2)
    rt.roster = undefined
    const unresolved = view()
    expect(unresolved.members.map(m => m.ik)).toEqual(['m0'])
    expect(unresolved.joined).toBe(1)
    expect(unresolved.online).toBe(0)
    expect(unresolved.roles[0].holders).toBe(0)
    expect(unresolved.roles[1]).toBe(before.roles[1])
    rt.roster = { role: 'member' }
    const admitted = view()
    expect(admitted.joined).toBe(61)
    expect(admitted.online).toBe(1)
    expect(admitted.roles[0].holders).toBe(60)
    expect(admitted.members.at(-1)?.ik).toBe('m119')
    rt.roster = null
    expect(view().members).toEqual(before.members)
  } finally {
    rt.queue.free()
  }
})

test('local names, profile lock expiry and voice presence update independently', () => {
  const { s, rt, env, view } = room()
  try {
    s.members.m100.reset = { last: 'x', hide: [], lock: { until: 2, fields: ['name'] } }
    s.members.m100.joinId = 'entry'
    s.members.m100.profile = { nick: 'Pilot', in: 'entry' } as unknown as AclContent
    const seat = { ik: 'm100', video: false, muted: false, deafened: false }
    env.voice = () => ({ one: [seat], two: [{ ...seat, ik: 'm80' }] })
    const before = view()
    expect(before.members[100].profileLocked).toBe(true)
    expect(before.members[100].nick).toBeUndefined()
    env.profileName = ik => (ik === 'm100' ? 'Taylor' : ik)
    env.now = () => 2000
    const expired = view()
    expect(expired.members[100]).toMatchObject({ profileName: 'Taylor', nick: 'Pilot' })
    expect(expired.members[100].profileLocked).toBeUndefined()
    expect(expired.voice).toBe(before.voice)
    env.voice = () => ({ one: [{ ...seat, muted: true }], two: [{ ...seat, ik: 'm80' }] })
    const muted = view()
    expect(muted.members).toBe(expired.members)
    expect(muted.voice.one).not.toBe(before.voice.one)
    expect(muted.voice.two).toBe(before.voice.two)
    expect(before.voice.one[0].muted).toBe(false)
    env.contact = ik => ik === 'm100'
    env.name = ik => (ik === 'm100' ? 'Cap' : ik)
    expect(view().members[100]).toMatchObject({ name: 'Cap', contact: true, profileName: 'Taylor' })
  } finally {
    rt.queue.free()
  }
})

test('changing viewer removes privileged fields from previously visible rows', () => {
  const { s, rt, env, view } = room()
  try {
    s.members.m50.admin = { bits: P.Kick, adm: false }
    s.members.m50.rank = ADMIN_RANK
    Object.assign(s.members.m80, {
      timeoutUntil: 12000,
      timeoutReason: 'private',
      codeId: 'c',
      codeLabel: 'invite',
    })
    const owner = view()
    expect(owner.members[50].below).toBe(true)
    expect(owner.members[50].adminActs?.revoke).toBe(true)
    expect(owner.members[80]).toMatchObject({
      timeoutReason: 'private',
      via: { id: 'c', label: 'invite' },
    })
    env.me = 'm75'
    const peer = view()
    expect(peer.members[50].below).toBe(false)
    expect(peer.members[50].adminActs).toBeUndefined()
    expect(peer.members[80].timeoutReason).toBeUndefined()
    expect(peer.members[80].via).toBeUndefined()
    expect(peer.members[80].resetProfile).toBeUndefined()
  } finally {
    rt.queue.free()
  }
})
