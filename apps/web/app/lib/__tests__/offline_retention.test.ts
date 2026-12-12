import { expect, test } from 'bun:test'
import {
  autoKeepsFile,
  DEFAULT_RETENTION as policy,
  deviceLimit,
  MIB,
  parseRetention,
  plan,
  retentionJson,
  type ScopeState,
} from '../offline/retention'

const channel = (i: number): ScopeState => ({
  kind: 'channel',
  server: 'club',
  scope: 'c:' + i,
  top: 300,
  held: 300,
  bytes: 300,
  lastOpened: 100 + i,
  lastActivity: 0,
  behind: 0,
  autoMedia: 0,
  manual: false,
})

test('per-server budget goes to the most recently opened first', () => {
  const scopes = Array.from({ length: 6 }, (_, i) => channel(i + 1))
  const actions = plan(scopes, policy, 120).actions
  expect(actions).toEqual([{ kind: 'release', scope: 'c:1' }])
})

test('a full automatic copy can catch up and counts roots with their replies', () => {
  const s = { ...channel(1), held: 900, behind: 40 }
  expect(plan([s], policy, 120).actions).toEqual([{ kind: 'fetch', scope: 'c:1', newest: 40 }])
  expect(plan([s], policy, 120, { noFetch: true }).actions).toEqual([])
  expect(
    plan([{ ...s, manual: true }], policy, 120, { deviceRoom: 0, noFetch: true }).actions
  ).toEqual([])
  expect(plan([{ ...s, denied: true }], policy, 120).actions[0].kind).toBe('release')
})

test('device room includes images and releases media-only scopes', () => {
  const s = { ...channel(1), autoMedia: 500 }
  expect(plan([s], policy, 120, { deviceRoom: 350 })).toEqual({
    actions: [{ kind: 'trim_media', scope: 'c:1', keepBytes: 50 }],
    autoBytes: 350,
  })
  expect(deviceLimit(1000)).toBe(200)
  expect(deviceLimit(20_000 * MIB)).toBe(2048 * MIB)
  expect(autoKeepsFile('letter', 'image/png', 3 * MIB, policy)).toBe(true)
  expect(autoKeepsFile('channel', 'image/png', 3 * MIB, policy)).toBe(false)
  expect(autoKeepsFile('channel', 'image/png', -3, policy)).toBe(false)
})

test('unbounded choices round trip, malformed settings do not change the policy', () => {
  const value = { ...policy, dms: { count: Infinity, days: Infinity } }
  expect(parseRetention(retentionJson(value))).toEqual(value)
  expect(parseRetention('{"v":1,"channels":null}')).toEqual(policy)
})
