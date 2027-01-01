import { client } from '../client/client'
import { decode } from '../api/gen'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'
import { expect, test } from 'bun:test'
import { ApiError } from '../api'
import { Secret } from '../secret'
import { EMPTY_NOTIFY, allowsAlert, setKind } from '../notify'
import { hostedRules, applyHosted, reconcileRules } from '../push_rules'
import type { InstanceInfo } from '../types'
import { testAccount } from './test_account'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'

test('the generated account response accepts timed and indefinite notification mutes', () => {
  const rules = hostedRules({
    ...EMPTY_NOTIFY,
    channels: { '7': { muteUntil: 1743880500000 }, '8': { muteUntil: 'forever' } },
  })
  const response = decode.RulesResponse.parse({ revision: 2, rules })
  expect(response.ok && response.value.rules.channels).toEqual(rules.channels)
  const invalid = decode.NotifyMuteUntil.parse({ at: 1743880500000 })
  expect(invalid.ok).toBe(false)
})

test('concurrent devices preserve unrelated edits to the same place rule and clear a removed scope', () => {
  const base = hostedRules({
    ...EMPTY_NOTIFY,
    servers: { shared: { level: 'all' } },
    dms: { '1': { level: 'nothing' } },
  })
  const mine = {
    ...base,
    servers: { shared: { level: 'all' as const, muteUntil: 'forever' as const } },
    dms: {},
  }
  const theirs = {
    ...base,
    servers: {
      shared: { level: 'mentions' as const, suppressRoles: true },
      second: { level: 'nothing' as const },
    },
    threads: { t11: true },
  }
  const next = reconcileRules(base, mine, theirs)
  expect(next.servers).toEqual({
    shared: { level: 'mentions', muteUntil: 'forever', suppressRoles: true },
    second: { level: 'nothing' },
  })
  expect(next.dms).toEqual({})
  expect(next.threads).toEqual({ t11: true })
})

test('unmuting the last local setting keeps a level added on another device', () => {
  const base = hostedRules({ ...EMPTY_NOTIFY, channels: { '7': { muteUntil: 'forever' } } })
  const unmuted = hostedRules(EMPTY_NOTIFY)
  const edited = hostedRules({
    ...EMPTY_NOTIFY,
    channels: { '7': { muteUntil: 'forever', level: 'mentions' } },
  })
  const expected = { '7': { level: 'mentions' } }
  expect(reconcileRules(base, unmuted, edited).channels).toEqual(expected)
  expect(reconcileRules(base, edited, unmuted).channels).toEqual(expected)
})

test('devices clearing separate fields leave no empty rule', () => {
  const base = hostedRules({
    ...EMPTY_NOTIFY,
    servers: { club: { suppressRoles: true, level: 'all' } },
  })
  const mine = hostedRules({ ...EMPTY_NOTIFY, servers: { club: { suppressRoles: true } } })
  const theirs = hostedRules({ ...EMPTY_NOTIFY, servers: { club: { level: 'all' } } })
  expect(reconcileRules(base, mine, theirs).servers).toEqual({})
})

test('the account rule payload keeps peer rooms, peer follow keys and desktop settings local', () => {
  const room = 'X'.repeat(43),
    peer = 'p2p:' + room + '#' + 'Y'.repeat(43)
  const prefs = {
    ...setKind(EMPTY_NOTIFY, 'friend_requests', false),
    p2p: { [room]: { level: 'nothing' as const } },
    desktop: true,
    threads: { [peer]: false, t7: true },
  }
  const shared = hostedRules(prefs)
  expect(Object.keys(shared)).toEqual([
    'v',
    'servers',
    'channels',
    'dms',
    'threads',
    'kinds',
    'quiet_hours',
  ])
  expect(JSON.stringify(shared).includes(room)).toBe(false)
  const own = applyHosted(prefs, { ...shared, threads: { t12: false } }, 0)
  expect(own.p2p).toEqual(prefs.p2p)
  expect(own.desktop).toBe(true)
  expect(own.threads).toEqual({ [peer]: false, t12: false })
  expect(own.kinds).toEqual({ friend_requests: false })
})

test('both shared builds apply the time zone and both fall-back hours at the same boundary', async () => {
  const p = { ...EMPTY_NOTIFY, quietHours: { start: 1320, end: 420, zone: 'America/Chicago' } }
  try {
    for (const build of [wasmBuild, jsBuild]) {
      await loadPerms(build)
      for (const at of ['2026-11-01T06:30:00Z', '2026-11-01T07:30:00Z'])
        expect(allowsAlert(p, 'dms', Date.parse(at))).toBe(false)
      expect(allowsAlert(p, 'dms', Date.parse('2026-11-01T13:00:00Z'))).toBe(true)
      expect(allowsAlert(setKind(p, 'dms', false), 'dms', Date.parse('2026-11-01T14:00:00Z'))).toBe(
        false
      )
    }
  } finally {
    await loadPerms()
  }
})

test('legacy discovery makes no rule request, the first sync imports old mutes, and a stale revision merges a sibling setting', async () => {
  const timed = testClock()
  const account = testAccount('reader', 'https://push-rules.test')
  const token = Secret.of('test-token')
  const fields = { guests: true, uploads: true, previews: true, identity_assertions: true }
  const info: InstanceInfo = {
    software: 'rchat',
    id: 'test',
    name: 'Test',
    host: 'push-rules.test',
    version: '0.4.0',
    api_version: '1.1',
    public_url: account.conn.origin,
    api_url: account.conn.origin + '/api',
    ws_url: 'wss://push-rules.test/api/ws',
    instance_url: account.conn.origin + '/api/instance',
    jwks_uri: account.conn.origin + '/.well-known/jwks.json',
    features: fields,
    limits: {
      message_chars: 4000,
      name_chars: 100,
      upload_bytes: 100,
      media_retention_secs: 100,
      page_size: 50,
      assertion_ttl_secs: 60,
    },
  }
  let stored = hostedRules(EMPTY_NOTIFY),
    revision = 0
  const calls: string[] = []
  const original = account.api.call
  own(original, old => {
    account.api.call = old
  })
  account.api.call = (async (
    op: { method: string },
    args: { body?: { revision: number; rules: typeof stored } }
  ) => {
    calls.push(op.method)
    if (args.body) {
      if (revision === 0) {
        revision++
        stored = { ...stored, threads: { t22: true } }
        throw new ApiError('conflict', 409)
      }
      expect(args.body.revision).toBe(revision)
      stored = args.body.rules
      revision++
    }
    return { revision, rules: stored }
  }) as typeof account.api.call
  account.store.setState({
    guest: false,
    instance: info,
    token,
    notifyPrefs: { ...EMPTY_NOTIFY, dms: { '3': { muteUntil: 'forever' } } },
  })
  await timed.pass(250)
  expect(calls).toEqual([])
  account.store.setState({ instance: { ...info, features: { ...fields, web_push: true } } })
  await timed.pass(200)
  expect(calls.length).toBe(4)
  expect(stored.dms).toEqual({ '3': { muteUntil: 'forever' } })
  expect(account.store.getState().notifyPrefs.threads).toEqual({ t22: true })
  account.store.setState({ token: null })
  await timed.pass(140_000)
  expect(calls.length).toBe(4)
})

test('device registration waits for the same account and leaves another account free', async () => {
  const nav = Object.getOwnPropertyDescriptor(globalThis, 'navigator')
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: {} })
  own(nav, previous => {
    if (previous) Object.defineProperty(globalThis, 'navigator', previous)
    else Reflect.deleteProperty(globalThis, 'navigator')
  })
  let release!: () => void
  const hold = new Promise<void>(resolve => (release = resolve))
  const work: string[] = []
  const first = client.device.withPushLock('account A', async () => {
    work.push('removing A')
    await hold
    throw Error('registration expired')
  })
  const next = client.device.withPushLock('account A', async () => work.push('adding A'))
  await client.device.withPushLock('account B', async () => work.push('adding B'))
  expect(work).toEqual(['removing A', 'adding B'])
  release()
  expect(await first.catch((error: Error) => error.message)).toBe('registration expired')
  await next
  expect(work).toEqual(['removing A', 'adding B', 'adding A'])
})
