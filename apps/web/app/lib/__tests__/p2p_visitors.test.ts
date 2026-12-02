import { beforeAll, describe, expect, test } from 'bun:test'
import { AclWorld, devOwner } from './p2p_acl_world'
import { AGREED } from '../p2p/limits'
import { KICK, SERVER } from '../p2p/acl/rules'
import type { Carried } from '../p2p/acl_room'
import { keyId, newKeyPair } from '../p2p/keys'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import {
  BRIDGES_MAX,
  NO_VISITORS,
  parseVisitors,
  visitorsContent,
  type RoomVisitors,
} from '../p2p/visitors'
import { loadPerms } from './helpers/perms'

beforeAll(() => loadPerms())

const KEYS = Array.from({ length: 10 }, () => keyId(newKeyPair().pk))
const ik = (n: number) => KEYS[n]

const world = () => {
  const w = new AclWorld({ model: false, agreed: AGREED })
  w.genesis('O1', ['O'])
  w.channel('O1')
  return w
}
const role = (w: AclWorld, pos: number, bits: number) => w.ok('O1', 'role_create', { pos, bits }).id
const join = (w: AclWorld, dev: string) => {
  w.ok('O1', 'add', { to: devOwner(dev) })
  return w.ok(dev, 'join')
}
const visitors = (w: AclWorld) => parseVisitors(w.state().facts.visitors ?? null)

describe('visitors: a room keeps its bridges and what visitors may do in a register', () => {
  test('nothing is open to visitors in a room that never wrote it', () => {
    expect(visitors(world())).toEqual(NO_VISITORS)
    expect(NO_VISITORS).toEqual({
      bridges: [],
      read: false,
      chat: false,
      voice: false,
      members: true,
    })
  })

  test('admitted by the generic rule; only owners and Manage server holders change it', () => {
    const w = world()
    const MGR = role(w, 5, SERVER)
    const MOD = role(w, 4, KICK)
    for (const d of ['A1', 'B1']) join(w, d)
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    w.ok('O1', 'assign', { to: 'B', role: MOD })
    const open: RoomVisitors = {
      bridges: [ik(1)],
      read: true,
      chat: false,
      voice: false,
      members: true,
    }
    const rows: [string, string, Record<string, unknown>, RoomVisitors][] = [
      ['the owner', 'O1', { bridges: [ik(1)], read: true }, open],
      [
        'Manage server',
        'A1',
        { bridges: [ik(1), ik(2)], read: true, chat: true, voice: true, members: true },
        { bridges: [ik(1), ik(2)], read: true, chat: true, voice: true, members: true },
      ],
      [
        'a moderator without it',
        'B1',
        { bridges: [ik(9)], read: true, chat: true, voice: true, members: true },
        { bridges: [ik(1), ik(2)], read: true, chat: true, voice: true, members: true },
      ],
      [
        'malformed fields, no strike',
        'A1',
        { bridges: 'all', read: 1, chat: 'yes', voice: null, members: 'no', more: 1 },
        NO_VISITORS,
      ],
      [
        'members kept from visitors',
        'A1',
        { bridges: [], members: false },
        { ...NO_VISITORS, members: false },
      ],
      [
        'too many bridges',
        'A1',
        { bridges: [ik(1), ik(2), ik(3), ik(4), ik(5)], read: true },
        { bridges: [], read: true, chat: false, voice: false, members: true },
      ],
      [
        'a bridge that is no identity key',
        'A1',
        { bridges: [ik(1), 'bridge'], chat: true },
        { bridges: [], read: false, chat: true, voice: false, members: true },
      ],
    ]
    for (const [what, dev, c, want] of rows) {
      expect([what, w.act(dev, 'visitors', c).v.s]).toEqual([what, 'A'])
      expect([what, visitors(w)]).toEqual([what, want])
    }
  })

  test('a write keeps the fields it does not change, a newer app’s included', () => {
    const now = { bridges: [ik(1)], read: true, members: false, later: 1 }
    expect(visitorsContent(now, { chat: true })).toEqual({
      bridges: [ik(1)],
      read: true,
      chat: true,
      voice: false,
      members: false,
      later: 1,
    })
    expect(visitorsContent(now, { publish: ik(2) })).toMatchObject({ bridges: [ik(1), ik(2)] })
    expect(visitorsContent(now, { publish: ik(1) })).toMatchObject({ bridges: [ik(1)] })
    expect(visitorsContent(now, { unpublish: ik(1) })).toMatchObject({ bridges: [], read: true })
    expect(visitorsContent(null, {})).toEqual({
      members: true,
      bridges: [],
      read: false,
      chat: false,
      voice: false,
    })
    const full = { bridges: Array.from({ length: BRIDGES_MAX }, (_, i) => ik(i + 1)) }
    expect(visitorsContent(full, { publish: ik(9) })).toBeNull()
    expect(visitorsContent(full, { publish: ik(9), unpublish: ik(1) })).not.toBeNull()
  })

  test('an upgrade carries the register', () => {
    const entry = CARRY_REGISTERS.find(r => r.type === 'visitors')!
    const s = { visitors: { bridges: [ik(1)], read: true, later: 2 } } as unknown as Carried
    expect(entry.keys(s)).toEqual([''])
    expect(entry.content(s, '', {})).toEqual({ bridges: [ik(1)], read: true, later: 2 })
    expect(entry.keys({} as unknown as Carried)).toEqual([])
    const steps = CARRY_REGISTERS.map(r => r.step(''))
    expect(steps.filter(x => x === entry.step('')).length).toBe(1)
  })
})
