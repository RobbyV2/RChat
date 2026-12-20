import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { CommandEntry } from '../../components/settings/command_log'
import { registerAppActions } from '../actions'
import { ctxFor } from '../actions/ctx'
import { actionById, runAction } from '../actions/registry'
import { AccountProvider } from '../client/react'
import { defineAction } from '../actions/registry'
import { CommandLog, UNDO_MS } from '../command_log/session'
import type { LogEntry } from '../command_log/types'
import { byDay, copyEntry, matchEntries } from '../command_log/view'
import { memoryRecords } from '../platform/memory_records'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

registerAppActions()

const noon = new Date(2026, 2, 9, 12).getTime()
const entries: LogEntry[] = [
  {
    id: 'a',
    v: 1,
    at: noon,
    actor: { account: 'sam' },
    via: 'server',
    title: 'award',
    action: 'srv.award',
    outcome: 'ok',
    target: { kind: 'server', label: 'Events' },
    text: 'Done',
    args: [
      { name: 'member', value: 'Carol' },
      { name: 'reason', value: '[hidden]' },
    ],
  },
  {
    id: 'b',
    v: 1,
    at: new Date(2026, 2, 8, 23).getTime(),
    actor: { account: 'sam' },
    via: 'notice',
    action: 'notice',
    title: 'Reminder',
    outcome: 'info',
  },
  {
    id: 'c',
    v: 1,
    at: new Date(2026, 2, 8, 1).getTime(),
    actor: { account: 'sam' },
    via: 'api',
    action: 'api',
    title: 'GET /api/v1/me',
    outcome: 'error',
    text: '401',
  },
]

test('filters cover expanded details and groups follow the local calendar', () => {
  expect(matchEntries(entries, 'error', '401')).toEqual([entries[2]])
  expect(matchEntries(entries, 'reply', '  CAROL ')).toEqual([entries[0]])
  expect(matchEntries(entries, 'notice', 'rem')).toEqual([entries[1]])
  expect(matchEntries(entries, 'all', 'nothing')).toEqual([])
  expect(byDay(entries, noon)).toEqual([
    ['Today', [entries[0]]],
    ['Yesterday', entries.slice(1)],
  ])
  expect(copyEntry(entries[0])).toContain('member = Carol, reason = [hidden]')
})

test('the row carries expansion state, a text outcome, time and masked server labels', () => {
  const account = testAccount('sam')
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <CommandEntry entry={entries[0]} expanded toggle={() => {}} showActions={() => {}} />
    </AccountProvider>
  )
  expect(html).toContain('aria-expanded="true"')
  expect(html).toContain('data-long-press')
  expect(html).toContain('streamer')
  expect(html).toContain('Events')
  expect(html).toContain('Done')
  expect(html).toContain('Server command')
  expect(html).toContain('<time')
})

test('only a live log has actions, with single-use and expiring undo', async () => {
  const clock = testClock(noon)
  const account = testAccount('undo')
  const other = testAccount('unattached')
  const records = memoryRecords()
  const log = own(await CommandLog.open(account, records), l => l.remove())
  let undone = 0
  own(
    defineAction({
      id: 'test.undo',
      title: 'Undoable',
      scope: 'global',
      available: () => true,
      run: () => ({
        kind: 'ok',
        text: 'Done',
        undo: () => {
          undone++
        },
      }),
    }),
    off => off()
  )
  const ctx = () => ctxFor(account.store.getState(), { kind: 'none' }, 'palette', account)
  const action = actionById('core.command_log.open')!
  expect(action.available(ctxFor(other.store.getState(), { kind: 'none' }, 'palette', other))).toBe(
    false
  )
  await runAction('core.command_log.open', ctx())
  expect(account.store.getState().activeDialog).toMatchObject({
    kind: 'settings',
    section: 'command_log',
  })
  clock.advance(1)
  await runAction('test.undo', ctx())
  const first = (await log.read()).entries[0]
  expect(first.undo).toBe('available')
  await log.undo(first.id)
  await expect(log.undo(first.id)).rejects.toThrow()
  expect(undone).toBe(1)
  expect((await log.read()).entries[0].undo).toBe('used')
  clock.advance(1)
  await runAction('test.undo', ctx())
  const next = (await log.read()).entries[0]
  clock.advance(UNDO_MS)
  await expect(log.undo(next.id)).rejects.toThrow()
  expect((await log.read()).entries[0].undo).toBe('expired')
  await log.signOut()
  expect(action.available(ctx())).toBe(false)
})
