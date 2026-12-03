import { afterAll, describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  atLeast,
  bit,
  baseBits,
  channelMask,
  checkBitsEdit,
  checkOverwriteEdit,
  derivedRow,
  everyoneStage,
  fromWire,
  hasBit,
  known,
  managesRole,
  mayAssign,
  mayModerate,
  mayUnassign,
  moved,
  outranks,
  ready,
  registry,
  reorder,
  serverBits,
  toWire,
  unload,
  widens,
  type Actor,
  type Ow,
  type PermsModule,
  type Rank,
  type Refusal,
  type Who,
} from '../perms'
import { ALL_PERMS, ChannelPermBit, Perm } from '../types'
import { authCore, channelPerms, P, type ChanFacts } from '../p2p/acl/rules'
import { REPORTS } from '../p2p/state'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'
import { authCase, worldLines, type AuthWorlds } from './helpers/perm_auth_cases'

const ASSETS = join(
  fileURLToPath(new URL('.', import.meta.url)),
  '..',
  '..',
  '..',
  '..',
  '..',
  'assets'
)
const json = <T>(name: string) => JSON.parse(readFileSync(join(ASSETS, name), 'utf8')) as T

type MaskList = (string | number)[]
interface RowCase {
  allow?: MaskList
  deny?: MaskList
  merge?: boolean
  can?: string
}
interface ChannelCase {
  name: string
  who: 'staff' | 'owner' | 'admin' | 'member' | 'guest' | 'visitor'
  mask?: MaskList
  roles?: MaskList
  caps?: MaskList
  everyone?: MaskList
  restrict?: number
  voice?: boolean
  ev?: RowCase
  rows?: RowCase[]
  own?: RowCase
  timed_out?: boolean
  acting?: boolean
  out: MaskList
}
interface EditCase {
  name: string
  actor: MaskList
  exempt: boolean
  before: RowCase | null
  after: RowCase | null
  subject_ok: boolean
  out: number
}
interface BitsCase {
  name: string
  actor: MaskList
  exempt: boolean
  before: MaskList
  after: MaskList
  out: number
}

interface Cases {
  hosted: {
    channel: ChannelCase[]
    edits: EditCase[]
    bits: BitsCase[]
    configured: { webhook: MaskList; read_link: MaskList }
  }
  p2p5: { channel: ChannelCase[]; edits: EditCase[] }
  p2p6: { channel: ChannelCase[]; edits: EditCase[] }
  p2p4: {
    channel_bits: { bit: number; out: string }[]
    channel_worlds: string[]
    auth_ranks: string[]
    auth_lists: string[]
    auth_worlds: AuthWorlds[]
    auth_cases: string[]
    voice_worlds: { bits: number[]; out: string }
  }
}
const cases = json<Cases>('perm_cases.json')

interface World {
  owner: boolean
  everyone: number
  roles: [number, number]
  holds: number
  rows: [Row, Row, Row, Row]
  restrict: number
}
type Row = [number, number] | undefined

const heldOf = (w: World) => w.roles.slice(0, w.holds).reduce((m, b) => m | b, 0)

// The member's mask in the channel.
const maskOf = (w: World, rules: number, voice = false) => {
  const ow = (row: Row): Ow | undefined =>
    row && { allow: fromWire(row[0], rules), deny: fromWire(row[1], rules) }
  return channelMask(
    w.owner ? { kind: 'owner' } : { kind: 'member', roles: fromWire(heldOf(w), rules) },
    fromWire(w.everyone, rules),
    {
      everyone: ow(w.rows[0]),
      restrictView: (w.restrict & 1) !== 0,
      restrictSend: (w.restrict & 2) !== 0,
      voice,
      roles: w.rows.slice(1, 1 + w.holds).flatMap(r => ow(r) ?? []),
      member: ow(w.rows[3]),
    },
    rules
  )
}

// The wire mask of the member, or null for every bit.
const run = (w: World, rules: number): number | null => {
  const mask = maskOf(w, rules)
  const manages = w.owner || ((w.everyone | heldOf(w)) & P.ManageChannels) !== 0
  return manages && mask === known(rules) ? null : toWire(mask, rules)
}

// The same world as P2P facts, for `channelPerms`: the member is 'p', the channel 'v'.
const factsOf = (w: World): ChanFacts => {
  const names = ['r:everyone', 'r:r1', 'r:r2', 'u:p']
  const ov = new Map(
    w.rows.flatMap((r, i) => (r ? [[names[i], { allow: r[0], deny: r[1] }] as const] : []))
  )
  return {
    owners: new Set(w.owner ? ['p'] : []),
    bits: new Map([
      ['everyone', w.everyone],
      ['r1', w.roles[0]],
      ['r2', w.roles[1]],
    ]),
    holds: new Map([['p', new Set(['r1', 'r2'].slice(0, w.holds))]]),
    overwrites: new Map([['v', ov]]),
    channels: new Map([
      [
        'v',
        {
          kind: 'voice',
          restrict_view: (w.restrict & 1) !== 0,
          restrict_send: (w.restrict & 2) !== 0,
        },
      ],
    ]),
  } as unknown as ChanFacts
}

// A list of bit names, numbers, the groups OPEN and SEND_GROUP, and `-name` removals.
const SEND_GROUP = [
  'SendMessages',
  'AddReactions',
  'AttachFiles',
  'EmbedLinks',
  'CreatePolls',
  'StartThreads',
]
const maskList = (list: MaskList): bigint => {
  const one = (name: string): bigint =>
    name === 'OPEN'
      ? registry()
          .filter(b => b.everyone && b.scope === 'channel' && b.hosted === 'live')
          .reduce((m, b) => m | b.value, 0n)
      : name === 'SEND_GROUP'
        ? SEND_GROUP.reduce((m, n) => m | bit(n), 0n)
        : bit(name)
  let m = 0n
  for (const v of list)
    m =
      typeof v === 'number' ? m | BigInt(v) : v.startsWith('-') ? m & ~one(v.slice(1)) : m | one(v)
  return m
}

type Fit = (mask: bigint) => bigint
const rowOf = (r: RowCase, member: boolean, fit: Fit) =>
  derivedRow(
    {
      allow: r.can === undefined ? fit(maskList(r.allow ?? [])) : 0n,
      deny: r.can === undefined ? fit(maskList(r.deny ?? [])) : 0n,
      merge: r.merge === true,
      canView: r.can?.includes('v') === true,
      canSend: r.can?.includes('s') === true,
      canReadHistory: r.can?.includes('h') === true,
    },
    member
  )

const channelCase = (c: ChannelCase, ruleset: number, everyone: bigint, fit: Fit) => {
  const roles = fit(maskList(c.roles ?? []))
  const who: Who =
    c.who === 'staff' || c.who === 'owner'
      ? { kind: c.who }
      : c.who === 'admin'
        ? { kind: 'admin', mask: maskList(c.mask ?? []), roles }
        : c.who === 'member'
          ? { kind: 'member', roles }
          : { kind: 'visitor', signedIn: c.who === 'visitor', caps: maskList(c.caps ?? []) }
  return channelMask(
    who,
    everyone,
    {
      everyone: c.ev && rowOf(c.ev, false, fit),
      restrictView: ((c.restrict ?? 0) & 1) !== 0,
      restrictSend: ((c.restrict ?? 0) & 2) !== 0,
      voice: c.voice === true,
      roles: (c.rows ?? []).map(r => rowOf(r, false, fit)),
      member: c.own && rowOf(c.own, true, fit),
    },
    ruleset,
    c.timed_out === true,
    c.acting === true
  )
}

const REFUSALS: (Refusal | null)[] = [null, 'grants', 'denies_moderation', 'outranked']
const editCase = (c: EditCase, fit: Fit) =>
  checkOverwriteEdit(
    fit(maskList(c.actor)),
    c.exempt,
    c.before ? rowOf(c.before, false, fit) : undefined,
    c.after ? rowOf(c.after, false, fit) : undefined,
    c.subject_ok
  )

// What a device does with a rules-5 mask: over the wire and back.
const wire5: Fit = m => fromWire(toWire(m, 5), 5)
const wire6: Fit = m => fromWire(toWire(m, 6), 6)

// A rules-5 case as P2P facts: the member is 'p', the channel 'v'.
const factsOf5 = (c: ChannelCase): ChanFacts => {
  const wire = (r: RowCase | undefined) =>
    r && { allow: toWire(maskList(r.allow ?? []), 5), deny: toWire(maskList(r.deny ?? []), 5) }
  const rows = c.rows ?? []
  const ov = new Map(
    [
      ['r:everyone', wire(c.ev)] as const,
      ...rows.map((r, i) => [`r:r${i}`, wire(r)] as const),
      ['u:p', wire(c.own)] as const,
    ].flatMap(([subject, row]) => (row ? [[subject, row] as const] : []))
  )
  return {
    owners: new Set(c.who === 'owner' ? ['p'] : []),
    bits: new Map([['everyone', toWire(maskList(c.roles ?? []), 5)]]),
    holds: new Map([['p', new Set(rows.map((_, i) => `r${i}`))]]),
    overwrites: new Map([['v', ov]]),
    channels: new Map([
      [
        'v',
        {
          kind: c.voice === true ? 'voice' : 'text',
          restrict_view: ((c.restrict ?? 0) & 1) !== 0,
          restrict_send: ((c.restrict ?? 0) & 2) !== 0,
        },
      ],
    ]),
    rules: 5,
  } as unknown as ChanFacts
}

const tri = (k: number, b: number): Row => (k === 0 ? undefined : k === 1 ? [b, 0] : [0, b])

afterAll(() => loadPerms())

const builds: [string, () => Promise<PermsModule>][] = [
  ['WebAssembly', wasmBuild],
  ['JavaScript', jsBuild],
]

for (const [name, build] of builds)
  describe(`the permission rules through the ${name} build`, () => {
    const load = () => loadPerms(build)

    test('single-bit channel worlds match the recorded outputs', async () => {
      await load()
      for (const rules of [2, 4])
        for (const { bit: b, out } of cases.p2p4.channel_bits) {
          let got = ''
          for (let i = 0; i < 2 * 2 * 3 * 81 * 4; i++) {
            const digit = (div: number, radix: number) => Math.floor(i / div) % radix
            const m = run(
              {
                owner: false,
                everyone: digit(1944, 2) * b,
                roles: [digit(972, 2) * b, 0],
                holds: digit(324, 3),
                rows: [
                  tri(digit(108, 3), b),
                  tri(digit(36, 3), b),
                  tri(digit(12, 3), b),
                  tri(digit(4, 3), b),
                ],
                restrict: digit(1, 4),
              },
              rules
            )
            got += m === null ? 'A' : (m & b) !== 0 ? '1' : '0'
          }
          expect(got === out).toBe(true)
        }
    })

    test('random channel worlds match the recorded outputs', async () => {
      await load()
      for (const rules of [2, 4])
        for (const line of cases.p2p4.channel_worlds) {
          const n = line.split(' ').map(Number)
          const row = (k: number): Row =>
            n[5 + 2 * k] === -1 ? undefined : [n[5 + 2 * k], n[6 + 2 * k]]
          const got = run(
            {
              owner: n[0] === 1,
              everyone: n[1],
              roles: [n[2], n[3]],
              holds: n[4],
              rows: [row(0), row(1), row(2), row(3)],
              restrict: n[13],
            },
            rules
          )
          expect([line, got]).toEqual([line, n[14] === -1 ? null : n[14]])
        }
    })

    test('voice follows View as recorded, in the mask and in what channel views carry', async () => {
      await load()
      const { bits, out } = cases.p2p4.voice_worlds
      const voice = bit('Connect') | bit('Speak') | bit('Video')
      const subset = (k: number) => bits.reduce((m, b, i) => ((k >> i) & 1 ? m | b : m), 0)
      const said = (m: bigint) => {
        const v = m & voice
        return v === 0n ? '0' : v === voice ? '1' : '?'
      }
      for (const rules of [2, 4]) {
        let mask = ''
        let view = ''
        for (let i = 0; i < 2 * 8 * 8 * 2 * 27 * 4; i++) {
          const digit = (div: number, radix: number) => Math.floor(i / div) % radix
          const w: World = {
            owner: digit(13824, 2) === 1,
            everyone: subset(digit(1728, 8)),
            roles: [subset(digit(216, 8)), 0],
            holds: digit(108, 2),
            rows: [
              tri(digit(36, 3), P.ViewChannel),
              tri(digit(12, 3), P.ViewChannel),
              undefined,
              tri(digit(4, 3), P.ViewChannel),
            ],
            restrict: digit(1, 4),
          }
          mask += said(maskOf(w, rules, true))
          view += said(fromWire(channelPerms(factsOf(w), 'p', 'v', rules), rules))
        }
        expect([rules, mask === out, view === out]).toEqual([rules, true, true])
      }
    })

    test('hosted channel cases', async () => {
      await load()
      for (const c of cases.hosted.channel) {
        const everyone = c.everyone === undefined ? baseBits() : maskList(c.everyone)
        expect([c.name, channelCase(c, 0, everyone, m => m)]).toEqual([c.name, maskList(c.out)])
      }
    })

    test('hosted edit cases', async () => {
      await load()
      for (const c of cases.hosted.edits)
        expect([c.name, editCase(c, m => m)]).toEqual([c.name, REFUSALS[c.out]])
      for (const c of cases.hosted.bits)
        expect([
          c.name,
          checkBitsEdit(maskList(c.actor), c.exempt, maskList(c.before), maskList(c.after)),
        ]).toEqual([c.name, REFUSALS[c.out]])
    })

    test('rules-5 channel cases, through the rules and through channelPerms', async () => {
      await load()
      for (const c of cases.p2p5.channel) {
        const want = toWire(maskList(c.out), 5)
        expect([c.name, toWire(channelCase(c, 5, 0n, wire5), 5)]).toEqual([c.name, want])
        if (c.timed_out !== true)
          expect([c.name, channelPerms(factsOf5(c), 'p', 'v')]).toEqual([c.name, want])
      }
    })

    test('rules-6 channel cases', async () => {
      await load()
      for (const c of cases.p2p6.channel)
        expect([c.name, toWire(channelCase(c, 6, 0n, wire6), 6)]).toEqual([
          c.name,
          toWire(maskList(c.out), 6),
        ])
    })

    test('rules-5 edit cases', async () => {
      await load()
      for (const c of cases.p2p5.edits)
        expect([c.name, editCase(c, wire5)]).toEqual([c.name, REFUSALS[c.out]])
    })

    test('rules-6 edit cases', async () => {
      await load()
      for (const c of cases.p2p6.edits)
        expect([c.name, editCase(c, wire6)]).toEqual([c.name, REFUSALS[c.out]])
    })

    test('the everyone stage and the channel bit table follow the rules', async () => {
      await load()
      const view = bit('ViewChannels')
      const send = bit('SendMessages')
      expect(everyoneStage(baseBits(), { restrictView: true }, 0)).toBe(
        baseBits() - view - bit('ChangeProfile') - bit('CreateInvites')
      )
      expect(everyoneStage(view, { everyone: { allow: send, deny: view } }, 0)).toBe(send)
      for (const [name, value] of Object.entries(ChannelPermBit)) {
        const found = registry().find(b => b.name === name)
        expect([name, found?.value, found?.scope, found?.hosted]).toEqual([
          name,
          value,
          'channel',
          'live',
        ])
      }
      const channel = registry().filter(b => b.scope === 'channel' && b.hosted === 'live')
      expect(channel.map(b => b.name).filter(n => !(n in ChannelPermBit) && !(n in Perm))).toEqual(
        []
      )
    })

    test('small authority worlds match the recorded outputs', async () => {
      await load()
      const { auth_ranks: ranks, auth_lists: lists, auth_worlds: worlds } = cases.p2p4
      for (const rules of [2, 4])
        for (const w of worlds) {
          let got = ''
          for (const line of worldLines(w, ranks, lists)) {
            const { e, x } = authCase(`${line} 0`)
            got += authCore(e, x, rules) ? '1' : '0'
          }
          expect([w.t, got === w.out]).toEqual([w.t, true])
        }
    })

    test('recorded authority decisions match', async () => {
      await load()
      for (const rules of [2, 4]) {
        const wrong = cases.p2p4.auth_cases.filter(line => {
          const { e, x, want } = authCase(line)
          return authCore(e, x, rules) !== want
        })
        expect(wrong).toEqual([])
      }
    })

    test('the registry is the fixture, and the TypeScript bit tables follow it', async () => {
      await load()
      expect(registry().map((b): unknown => ({ ...b, value: Number(b.value) }))).toEqual(
        json<unknown[]>('perm_bits.json')
      )
      for (const [name, value] of Object.entries(Perm))
        expect([name, bit(name)]).toEqual([name, value])
      for (const name of Object.keys(Perm))
        expect([name, registry().find(b => b.name === name)?.hosted]).toEqual([name, 'live'])
      // Create invites is one @everyone holds, outside the management bits.
      expect(Object.values(Perm).reduce((m, b) => m | b, 0n)).toBe(ALL_PERMS | Perm.CreateInvites)
      const managed = registry()
        .filter(b => b.hosted === 'live' && !b.everyone)
        .reduce((m, b) => m | b.value, 0n)
      expect(managed).toBe(ALL_PERMS)
      const wire = new Map(registry().flatMap(b => (b.p2p ? [[b.name, b.p2p] as const] : [])))
      const names: Record<keyof typeof P, string> = {
        ManageChannels: 'ManageChannels',
        ManageMessages: 'DeleteMessages',
        Kick: 'Kick',
        ManageServer: 'ManageServer',
        ManageRoles: 'ManageRoles',
        Ban: 'BanMembers',
        Invite: 'CreateInvites',
        MentionEveryone: 'MentionEveryone',
        ViewChannel: 'ViewChannels',
        SendMessages: 'SendMessages',
        TimeoutMembers: 'TimeoutMembers',
      }
      const since = (name: string) => (name === 'TimeoutMembers' ? 5 : 2)
      for (const [name, value] of Object.entries(P))
        expect([name, wire.get(names[name as keyof typeof P])]).toEqual([
          name,
          { value, state: 'live', since: since(name) },
        ])
      // The display bits: Manage reports, Manage webhooks and Manage automations.
      const display = REPORTS | (1 << 29) | (1 << 30)
      expect(
        ['ManageReports', 'ManageWebhooks', 'ManageAutomations'].map(name => wire.get(name)?.value)
      ).toEqual([REPORTS, 1 << 29, 1 << 30])
      expect(toWire(known(4), 4)).toBe(
        Object.entries(P).reduce((m, [name, b]) => (since(name) <= 4 ? m | b : m), display)
      )
      expect(toWire(0n, 4, 1 << 20)).toBe(1 << 20)
    })

    test('ranks, edits, order and sync answer', async () => {
      await load()
      expect(outranks({ tier: 'owner' }, { tier: 'role', pos: 9, tie: 'r' })).toBe(true)
      expect(outranks({ tier: 'owner' }, { tier: 'owner' })).toBe(false)
      expect(atLeast({ tier: 'owner' }, { tier: 'owner' })).toBe(true)
      expect(outranks({ tier: 'role', pos: 1, tie: 'b' }, { tier: 'role', pos: 1, tie: 'a' })).toBe(
        true
      )
      expect(outranks({ tier: 'role', pos: 1, tie: -3 }, { tier: 'role', pos: 1, tie: -7 })).toBe(
        true
      )
      expect(outranks({ tier: 'plain' }, { tier: 'role', pos: -2, tie: 'a' })).toBe(true)
      expect(outranks({ tier: 'plain' }, { tier: 'outside' })).toBe(true)
      const view = bit('ViewChannels')
      const send = bit('SendMessages')
      const kick = bit('Kick')
      expect(serverBits({ kind: 'admin', mask: kick, roles: 2n + view }, 0n, 0)).toBe(kick + view)
      const manager: Actor = {
        rank: { tier: 'role', pos: 3, tie: 1 },
        bits: bit('ManageRoles') + bit('AssignRoles') + kick,
      }
      const mid: Rank = { tier: 'role', pos: 2, tie: 1 }
      const low: Actor = { rank: { tier: 'role', pos: 1, tie: 1 }, bits: kick }
      const plain: Actor = { rank: { tier: 'plain' }, bits: 0n }
      expect(managesRole(manager, mid)).toBe(true)
      expect(managesRole(manager, manager.rank)).toBe(false)
      expect(managesRole(manager, mid, false)).toBe(false)
      expect(managesRole({ ...manager, bits: kick }, mid)).toBe(false)
      expect(
        managesRole({ rank: { tier: 'owner' }, bits: bit('ManageRoles') }, { tier: 'owner' })
      ).toBe(false)
      expect(mayModerate(manager, low, kick, false)).toBe(true)
      expect(mayModerate(low, manager, kick, false)).toBe(false)
      expect(mayModerate(manager, low, kick, true)).toBe(true)
      expect(mayModerate(manager, { ...low, bits: manager.bits }, kick, true)).toBe(false)
      expect(mayAssign(manager, mid, kick, true, undefined, 0)).toBe(true)
      expect(mayAssign(manager, mid, kick, true, plain, 0)).toBe(true)
      expect(mayAssign(manager, manager.rank, kick, true, plain, 0)).toBe(false)
      expect(mayAssign(manager, mid, bit('ManageChannels'), true, plain, 0)).toBe(false)
      expect(mayAssign(manager, mid, kick, false, plain, 0)).toBe(false)
      expect(mayAssign(manager, mid, kick, true, { ...low, bits: manager.bits }, 0)).toBe(true)
      expect(mayAssign(manager, mid, kick, true, { ...low, bits: manager.bits }, 0, true)).toBe(
        false
      )
      expect(mayAssign({ ...manager, bits: bit('ManageRoles') }, mid, 0n, true, plain, 0)).toBe(
        false
      )
      expect(mayUnassign(low, manager.rank, undefined)).toBe(true)
      expect(mayUnassign(manager, mid, low)).toBe(true)
      expect(mayUnassign(manager, manager.rank, low)).toBe(false)
      expect(mayUnassign(low, mid, manager)).toBe(false)
      expect(checkOverwriteEdit(view, false, undefined, { allow: view, deny: 0n }, true)).toBe(null)
      expect(checkOverwriteEdit(view, false, undefined, { allow: send, deny: 0n }, true)).toBe(
        'grants'
      )
      expect(checkOverwriteEdit(0n, false, undefined, { allow: 0n, deny: 2n }, true)).toBe(
        'denies_moderation'
      )
      expect(checkOverwriteEdit(2n, false, undefined, { allow: 0n, deny: 2n }, false)).toBe(
        'outranked'
      )
      expect(checkBitsEdit(4n, false, 0n, 5n)).toBe('grants')
      expect(checkBitsEdit(4n, true, 0n, 5n)).toBe(null)
      expect(reorder([1, 2, 3, 4], [4, 1, 3, 2], [2, 3, 4])).toEqual([1, 4, 3, 2])
      expect(moved([1, 2, 3, 4], [4, 1, 2, 3])).toEqual([4])
      expect(
        widens(
          [['r:1', view]],
          [
            ['r:1', view + send],
            ['u:a', view],
          ]
        )
      ).toEqual(['r:1', 'u:a'])
      expect(widens([], [])).toEqual([])
    })
  })

describe('masks above 32 bits', () => {
  test('keep their high bits through the operators', () => {
    const a = 2n ** 34n + 2n ** 31n + 5n
    const b = 2n ** 52n + 2n ** 34n + 4n
    expect(a & b).toBe(2n ** 34n + 4n)
    expect(a | b).toBe(2n ** 52n + 2n ** 34n + 2n ** 31n + 5n)
    expect(a & ~a).toBe(0n)
    expect(hasBit(a, 2n ** 31n)).toBe(true)
    expect(hasBit(a, 2n ** 32n)).toBe(false)
    expect(a ^ b).toBe(2n ** 52n + 2n ** 31n + 1n)
    expect(a ^ (2n ** 32n) ^ (2n ** 32n)).toBe(a)
  })
})

describe('loading the rules', () => {
  test('a decision before the load throws, and a failed load can be tried again', async () => {
    unload()
    expect(() => known(0)).toThrow('permission rules are not loaded')
    let failure: unknown = null
    await ready(() => Promise.reject(new Error('no module'))).catch((e: unknown) => {
      failure = e
    })
    expect(failure instanceof Error).toBe(true)
    await ready(wasmBuild)
    expect(known(4) > 0n).toBe(true)
  })
})
