import { beforeAll, describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join as joinPath } from 'node:path'
import { fileURLToPath } from 'node:url'
import { AclWorld, devOwner } from './p2p_acl_world'
import { AGREED } from '../p2p/limits'
import { KICK, SERVER } from '../p2p/acl/rules'
import type { Carried } from '../p2p/acl_room'
import { roomBanner } from '../p2p/roles'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import { sharedRules } from '../perms'
import {
  NO_COLORS,
  cleanColor,
  parseRoomColors,
  roomColorsContent,
  type RoomColors,
} from '../server_colors'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'

interface ColorCase {
  in: string
  out: string | null
}

const CASES = JSON.parse(
  readFileSync(
    joinPath(
      fileURLToPath(new URL('.', import.meta.url)),
      '..',
      '..',
      '..',
      '..',
      '..',
      'assets',
      'color_cases.json'
    ),
    'utf8'
  )
) as ColorCase[]

describe('a color reads the same here and on the server', () => {
  test('the render helper follows the cases', () => {
    for (const c of CASES) expect([c.in, cleanColor(c.in)]).toEqual([c.in, c.out])
    expect(cleanColor(7)).toBeNull()
    expect(cleanColor(null)).toBeNull()
  })

  for (const [name, build] of [
    ['wasm', wasmBuild],
    ['js', jsBuild],
  ] as const)
    test(`the shared rule follows them (${name})`, async () => {
      await loadPerms(build)
      const shared = sharedRules() as unknown as { place_color: (c: string) => string | undefined }
      for (const c of CASES) expect([c.in, shared.place_color(c.in) ?? null]).toEqual([c.in, c.out])
    })
})

beforeAll(() => loadPerms())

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
const colors = (w: AclWorld) => parseRoomColors(w.state().facts.colors ?? null)

describe('colors: a room keeps its header colors in a register', () => {
  test('admitted by the generic rule; only owners and Manage server holders change them', () => {
    const w = world()
    const MGR = role(w, 5, SERVER)
    const MOD = role(w, 4, KICK)
    for (const d of ['A1', 'B1']) join(w, d)
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    w.ok('O1', 'assign', { to: 'B', role: MOD })
    expect(colors(w)).toEqual(NO_COLORS)
    const rows: [string, string, Record<string, unknown>, RoomColors][] = [
      ['the owner', 'O1', { banner: '#FF0066', name: null }, { banner: '#ff0066', name: null }],
      [
        'Manage server',
        'A1',
        { banner: '#123456', name: '#ffffff' },
        { banner: '#123456', name: '#ffffff' },
      ],
      [
        'a moderator without it',
        'B1',
        { banner: '#000000' },
        { banner: '#123456', name: '#ffffff' },
      ],
      [
        'malformed fields, no strike',
        'A1',
        { banner: 'red', name: 7, more: 1 },
        { banner: null, name: null },
      ],
    ]
    for (const [what, dev, c, want] of rows) {
      expect([what, w.act(dev, 'colors', c).v.s]).toEqual([what, 'A'])
      expect([what, colors(w)]).toEqual([what, want])
    }
    expect(w.state().facts.colors as unknown).toEqual({ banner: 'red', name: 7, more: 1 })
  })

  test('a write keeps the fields it does not change, a newer app’s included', () => {
    expect(roomColorsContent({ banner: '#111111', glow: 1 }, { name: '#222222' })).toEqual({
      banner: '#111111',
      glow: 1,
      name: '#222222',
    })
    expect(roomColorsContent({ banner: '#111111' }, { banner: null })).toEqual({ banner: null })
  })

  test('the banner falls back to the old room color', () => {
    expect(roomBanner({ colors: NO_COLORS, color: 0x336699 })).toBe('#336699')
    expect(roomBanner({ colors: { banner: '#ff0066', name: null }, color: 0x336699 })).toBe(
      '#ff0066'
    )
    expect(roomBanner({ colors: NO_COLORS, color: null })).toBeUndefined()
  })

  test('an upgrade carries the colors', () => {
    const entry = CARRY_REGISTERS.find(r => r.type === 'colors')!
    const s = { colors: { banner: '#ff0066', extra: 2 } } as unknown as Carried
    expect(entry.keys(s)).toEqual([''])
    expect(entry.step('')).toBe('o')
    expect(entry.content(s, '', {})).toEqual({ banner: '#ff0066', extra: 2 })
    expect(entry.keys({} as unknown as Carried)).toEqual([])
  })
})
