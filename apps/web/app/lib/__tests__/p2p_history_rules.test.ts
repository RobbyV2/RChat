import { beforeAll, expect, test } from 'bun:test'
import {
  readsAllHistory,
  readsHistory,
  RULES_HISTORY,
  RULES_VERSION,
  type ChanFacts,
} from '../p2p/acl/rules'
import { bit, toWire } from '../perms'
import { loadPerms } from './helpers/perms'

beforeAll(() => loadPerms())

const wire = (rules: number, ...names: string[]) =>
  toWire(
    names.map(bit).reduce((a, b) => a | b, 0n),
    rules
  )

type Rows = Record<string, { allow?: number; deny?: number }>

// A room with an owner `o`, a member `m` who holds role `r`, a member `n` without roles, and the
// channels `open` and `quiet` (with `quiet`'s overwrites).
const room = (rules: number, everyone: number, role: number, quiet: Rows = {}): ChanFacts =>
  ({
    owners: new Set(['o']),
    bits: new Map([
      ['everyone', everyone],
      ['r', role],
    ]),
    holds: new Map([
      ['m', new Set(['r'])],
      ['n', new Set<string>()],
    ]),
    overwrites: new Map([['quiet', new Map(Object.entries(quiet))]]),
    channels: new Map([
      ['open', { kind: 'text' }],
      ['quiet', { kind: 'text' }],
      ['old', { kind: 'text', gone: true }],
    ]),
    rules,
  }) as unknown as ChanFacts

test('up to rules 5 the room setting decides for everyone', () => {
  expect(RULES_VERSION).toBeLessThan(RULES_HISTORY)
  const F = room(5, wire(5, 'ViewChannels', 'SendMessages'), 0)
  for (const who of ['o', 'm', 'n']) {
    expect([who, readsHistory(F, who, 'open', false, 5)]).toEqual([who, true])
    expect([who, readsHistory(F, who, 'open', true, 5)]).toEqual([who, false])
    expect([who, readsAllHistory(F, who, true, 5)]).toEqual([who, false])
  }
  expect(readsHistory(F, 'n', 'open', false)).toBe(true)
})

test('from rules 6 a member reads history where the channel gives them Read history', () => {
  const base = wire(6, 'ViewChannels', 'SendMessages', 'ReadHistory')
  const shared = room(6, base, 0)
  expect(readsHistory(shared, 'n', 'open', false, 6)).toBe(true)
  expect(readsAllHistory(shared, 'n', false, 6)).toBe(true)
  // The setting takes Read history from @everyone alone.
  expect(readsHistory(shared, 'n', 'open', true, 6)).toBe(false)
  expect(readsHistory(shared, 'o', 'open', true, 6)).toBe(true)
  const trusted = room(6, base, wire(6, 'ReadHistory'))
  expect(readsHistory(trusted, 'm', 'open', true, 6)).toBe(true)
  expect(readsHistory(trusted, 'n', 'open', true, 6)).toBe(false)
  expect(readsAllHistory(trusted, 'm', true, 6)).toBe(true)
})

test('a channel denies Read history to everyone and a role row gives it back', () => {
  const base = wire(6, 'ViewChannels', 'SendMessages', 'ReadHistory')
  const history = wire(6, 'ReadHistory')
  const F = room(6, base, 0, { 'r:everyone': { deny: history }, 'r:r': { allow: history } })
  expect(readsHistory(F, 'n', 'open', false, 6)).toBe(true)
  expect(readsHistory(F, 'n', 'quiet', false, 6)).toBe(false)
  expect(readsHistory(F, 'm', 'quiet', false, 6)).toBe(true)
  expect(readsAllHistory(F, 'n', false, 6)).toBe(false)
  expect(readsAllHistory(F, 'm', false, 6)).toBe(true)
  const own = room(6, base, 0, { 'u:n': { deny: history } })
  expect(readsHistory(own, 'n', 'quiet', false, 6)).toBe(false)
  expect(readsHistory(own, 'm', 'quiet', false, 6)).toBe(true)
})

test('Manage channels reads every history, and no View reads none', () => {
  const F = room(6, wire(6, 'ViewChannels'), wire(6, 'ManageChannels'))
  expect(readsHistory(F, 'm', 'open', true, 6)).toBe(true)
  expect(readsHistory(F, 'n', 'open', false, 6)).toBe(false)
  const hidden = room(6, wire(6, 'ReadHistory'), 0)
  expect(readsHistory(hidden, 'n', 'open', false, 6)).toBe(false)
})
