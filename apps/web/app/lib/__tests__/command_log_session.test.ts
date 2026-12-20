import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import { client } from '../client/client'
import { testClock } from './helpers/test_clock'
import { registerAppActions } from '../actions'
import { ctxFor } from '../actions/ctx'
import { defineAction, runAction } from '../actions/registry'
import type { AccountSession } from '../client/session'
import { begin } from '../command_log/capture'
import { HIDDEN, scrub, stripSpans } from '../command_log/redact'
import { prefsKey, tableName } from '../command_log/retention'
import { CommandLog } from '../command_log/session'
import type { LogEntry } from '../command_log/types'
import { memoryRecords } from '../platform/memory_records'
import type { RecordStore } from '../platform/records'
import { webRecordsOn } from '../platform/web_records'
import { msg } from './fixtures'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'

registerAppActions()

const ctx = (acct: AccountSession) => ctxFor(acct.store.getState(), { kind: 'none' }, 'key', acct)
const open = async (acct: AccountSession, records = memoryRecords()) => {
  const key = prefsKey(acct.keys.exactAccount())
  const raw = localStorage.getItem(key)
  own(key, () => (raw === null ? localStorage.removeItem(key) : localStorage.setItem(key, raw)))
  return own(await CommandLog.open(acct, records), log => log.remove())
}

test('no implicit session, exactly one entry per run, no message or secret payloads', async () => {
  const acct = testAccount('alice')
  const event = ctx(acct)
  const records = memoryRecords()
  await runAction('typing', event)
  const log = await open(acct, records)
  expect(await CommandLog.open(acct, records)).toBe(log)
  expect((await log.read()).entries).toEqual([])
  const target = ctxFor(
    acct.store.getState(),
    {
      kind: 'message',
      message: msg(33, { content: 'message body' }),
      list: 'c5',
    },
    'menu',
    acct
  )
  const action = {
    id: 'example.sensitive',
    title: 'Reset password',
    scope: 'global' as const,
    secret: true as const,
    available: () => true,
    run: () => {
      throw new Error('uncensored error')
    },
  }
  own(defineAction(action), off => off())
  own(defineAction({ ...action, id: 'example.egg', egg: true, run: () => {} }), off => off())
  await runAction('typing', event)
  await runAction('example.egg', event)
  expect(await runAction(action.id, target, { password: 'abc123' })).toMatchObject({
    kind: 'error',
  })
  const { entries } = await log.read()
  expect(entries).toHaveLength(2)
  const reset = entries.find(e => e.action === action.id)!
  expect(Object.keys(reset).sort()).toEqual([
    'action',
    'actor',
    'at',
    'id',
    'outcome',
    'title',
    'v',
    'via',
  ])
  expect(reset.outcome).toBe('error')
  expect(entries.find(e => e.action === 'core.typing')?.via).toBe('key')
  expect((await log.export('json')).text).not.toMatch(/abc123|message body|uncensored|example.egg/)
})

test('pause, clear and ending the session revoke even completions already in flight', async () => {
  const acct = testAccount('late')
  const records = memoryRecords()
  const log = await open(acct, records)
  const start = () => begin(acct, () => ({ kind: 'press', server: 'pixel' }))
  const delayed = start()!
  await log.setPreferences({ on: false })
  expect(start()).toBeUndefined()
  await log.setPreferences({ on: true })
  delayed('ok')
  const later = start()!
  start()!('ok')
  await log.clear()
  later('error')
  expect((await log.read()).entries).toEqual([])
  const latest = start()!
  start()!('ok')
  acct.lifetime.endSession()
  const reopened = await open(acct, records)
  latest('ok')
  expect((await reopened.read()).entries).toEqual([])
  await expect(log.export('json')).rejects.toThrow()
})

test('a transfer moves only the imported identity and expires stale completions', async () => {
  const records = memoryRecords()
  const a = testAccount('a')
  const b = testAccount('b')
  const attach = (acct: AccountSession) => {
    acct.store.setState(s => ({ settings: { ...s.settings, p2p: true } }))
    acct.identities.setAccount(acct.store.getState().me!.username)
    const peer = acct.identities.get()!
    peer.useP2p.setState({ ik: 'identity-1' })
    return peer
  }
  const from = await open(a, records)
  const to = await open(b, records)
  const first = attach(a)
  const second = attach(b)
  await runAction('typing', ctx(a))
  const press = () => begin(a, () => ({ kind: 'press', server: 'server', peer: first }))!
  press()('ok')
  const delayed = press()
  expect(await from.moveTo(to, second)).toBe(1)
  delayed('ok')
  expect((await from.read()).entries.map(r => r.action)).toEqual(['core.typing'])
  expect((await to.read()).entries.map(r => r.actor)).toEqual([
    { account: b.id, identity: 'identity-1' },
  ])
  await expect(from.moveTo(to, first)).rejects.toThrow()
})

test('free text is hidden in replies with offsets and omitted without them', async () => {
  const acct = testAccount('echo')
  const log = await open(acct)
  const action = {
    id: 'srv.account.club.link',
    title: 'Link',
    scope: 'server' as const,
    command: { server: 'pixel' },
    available: () => true,
    run: () => {},
    args: [{ kind: 'text' as const, name: 'code', log: 'hide' as const, prompt: 'Enter code' }],
  }
  const run = () =>
    begin(acct, () => ({
      kind: 'action',
      ctx: ctx(acct),
      action,
      args: { code: '@CODE' },
    }))!
  run()('ok', { kind: 'ok', text: 'Hi @\u2060CO', spans: [{ start: 3, end: 7, arg: 'args.code' }] })
  run()('ok', { kind: 'ok', text: 'Hi @\u2060CO' })
  run()('ok', { kind: 'ok', text: 'Hi @\u2060CO', spans: [{ start: 3, end: 8, arg: 'code' }] })
  const { entries } = await log.read()
  expect(entries).toHaveLength(3)
  expect(entries.filter(e => e.text).map(e => e.text)).toEqual(['Hi ' + HIDDEN])
  expect(entries.every(e => e.args?.[0].value === HIDDEN)).toBe(true)
  expect((await log.export('csv')).text).not.toContain('CO')
})

test('malformed and foreign records are inert and extras are dropped recursively', async () => {
  const records = memoryRecords()
  const acct = testAccount('records')
  const log = await open(acct, records)
  const table = records.open<LogEntry>(tableName(acct.keys.exactAccount()))
  const entry = {
    v: 1 as const,
    id: 'valid',
    at: acct.time.now(),
    actor: { account: acct.id, note: 'discard' },
    via: 'palette' as const,
    action: 'core.safe',
    title: 'ok',
    outcome: 'ok' as const,
    target: { kind: 'member', label: 'Alice', ref: { server: 'pixel', extra: 'discard' } },
    hidden: 'discard',
  }
  await table.put([
    entry,
    { ...entry, title: 'discard', id: 'foreign', actor: { account: 'other' } },
    { ...entry, title: 'discard', id: 'large', text: 'a'.repeat(450) },
  ])
  expect((await log.read()).entries.map(e => e.id)).toEqual(['valid'])
  expect((await log.export('json')).text).not.toContain('discard')
})

const stores: [string, () => RecordStore][] = [
  ['memory', memoryRecords],
  ['indexed', () => webRecordsOn(() => indexedDB)],
]
for (const [name, make] of stores) {
  test(
    name + ' keeps colliding hostnames separate through sign-out and account removal',
    async () => {
      const records = make()
      const a = testAccount('scope', 'https://localhost')
      const b = testAccount('scope', 'http://localhost')
      const one = await open(a, records)
      const two = await open(b, records)
      await one.setPreferences({ keep_after_sign_out: true })
      await runAction('typing', ctx(a))
      expect((await two.read()).entries).toEqual([])
      await runAction('typing', ctx(b))
      await one.signOut()
      await two.signOut()
      const kept = records.open(tableName(a.keys.exactAccount()))
      expect(await kept.count()).toBe(1)
      expect(await records.open(tableName(b.keys.exactAccount())).count()).toBe(0)
      await CommandLog.removeAccount(a.conn.origin, 'scope', records)
      expect(await records.open(tableName(a.keys.exactAccount())).count()).toBe(0)
      for (const acct of [a, b]) await records.remove(tableName(acct.keys.exactAccount()))
    }
  )
}

test('query keys, trust headers and coincident substitution spans are scrubbed', () => {
  expect(scrub('/x?%74oken=abc')).toBe('/x?%74oken=' + HIDDEN)
  expect(scrub('X-Trust-Token: abc')).toBe('X-Trust-Token: ' + HIDDEN)
  expect(
    stripSpans(
      'key=abcdef',
      [
        { start: 4, end: 6, arg: 'secret' },
        { start: 4, end: 10, arg: 'secret' },
      ],
      new Set(['secret'])
    )
  ).toBe('key=' + HIDDEN)
})

test('Working starts after 300 ms and cancellation releases even a stalled action', async () => {
  const clock = testClock()
  const acct = testAccount('working')
  const log = await open(acct)
  let aborted = false
  own(
    defineAction({
      id: 'test.slow',
      title: 'Slow',
      scope: 'global',
      available: () => true,
      run: ({ signal }) =>
        new Promise<void>(() => {
          signal?.addEventListener('abort', () => {
            aborted = true
          })
        }),
    }),
    off => off()
  )
  const pending = runAction('test.slow', ctx(acct))
  const toast = () => client.toasts.store.getState().find(t => t.feedback?.cancel)
  clock.advance(299)
  expect(toast()).toBeUndefined()
  clock.advance(1)
  expect(toast()?.text).toBe('Working')
  toast()?.feedback?.cancel?.()
  expect(await pending).toBe(false)
  expect(aborted).toBe(true)
  expect(toast()).toBeUndefined()
  expect((await log.read()).entries.map(e => e.outcome)).toEqual(['cancelled'])
  acct.lifetime.endSession()
  expect(client.toasts.store.getState().some(t => t.text === 'Cancelled')).toBe(false)
})

test('console operations keep only method, path template, approved query keys and status', async () => {
  const acct = testAccount('requests')
  const log = await open(acct)
  const request = {
    kind: 'api' as const,
    method: 'POST' as const,
    template: '/users/{username}',
    queryKeys: ['page', 'q', 'bad=sensitive'],
    body: 'secret-value',
    headers: { 'X-Trust-Proof': 'secret-proof' },
  }
  begin(acct, () => request)?.('error', 403)
  const data = await log.export('json')
  expect(data.text).not.toMatch(/secret|sensitive|Trust/)
  expect(JSON.parse(data.text).entries[0]).toMatchObject({
    via: 'api',
    outcome: 'error',
    text: '403',
    title: 'POST /users/{username}?page&q',
  })
})

test('only declared arguments survive, and unknown arguments cannot echo', async () => {
  const acct = testAccount('expansion')
  const log = await open(acct)
  const action = {
    id: 'test.extra',
    title: 'Expansion',
    scope: 'global' as const,
    available: () => true,
    run: () => ({ kind: 'info' as const, text: 'Token random-text' }),
  }
  own(defineAction(action), off => off())
  await runAction(action.id, ctx(acct), { extra: 'random-text' })
  expect((await log.read()).entries[0].text).toBe('Token ' + HIDDEN)
  expect((await log.export('json')).text).not.toContain('random-text')
})
