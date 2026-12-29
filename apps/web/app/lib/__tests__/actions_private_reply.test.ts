import { beforeAll, expect, test } from 'bun:test'
import { Copy, X } from 'lucide-react'
import { registerAppActions } from '../actions'
import { ctxFor } from '../actions/ctx'
import { itemFor, menuItems, openActionMenu } from '../actions/menu'
import { paletteCommands } from '../actions/palette'
import { actionsFor, defineAction, runAction } from '../actions/registry'
import type { Target, Via } from '../actions/types'
import { client } from '../client/client'
import { CommandLog } from '../command_log/session'
import { setSharing, sharing } from '../platform'
import { memoryRecords } from '../platform/memory_records'
import { drain } from './fixtures'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'

beforeAll(registerAppActions)

function reply(text = '  Private reply\nfor the recipient only  ') {
  const acct = testAccount('recipient')
  acct.store.setState({ view: { kind: 'channel', server: 'garden', channelId: 5 } })
  const copied: string[] = []
  const platform = own(sharing(), setSharing)
  setSharing({ ...platform, copyText: async value => !!copied.push(value) })
  const toasts = client.toasts.store
  own(toasts.getState(), state => toasts.setState(state, true))
  toasts.setState([], true)
  let dismissed = 0
  const row = new AbortController()
  const target = {
    kind: 'private_reply',
    text,
    dismiss: () => void dismissed++,
    lifetime: row.signal,
  } satisfies Target
  const ctx = (via: Via = 'menu') => ctxFor(acct.store.getState(), target, via, acct)
  return { acct, target, row, ctx, copied, toasts, dismissed: () => dismissed }
}

test('the private menu copies the exact text or dismisses the row for its recipient', async () => {
  const { acct, target, copied, dismissed, toasts } = reply()
  const log = own(await CommandLog.open(acct, memoryRecords()), log => log.remove())
  openActionMenu(10, 20, target, {}, acct)
  const menu = acct.store.getState().contextMenu!
  acct.store.getState().closeContextMenu()
  expect([menu.x, menu.y]).toEqual([10, 20])
  expect(menu.items.map(row => [row.label, row.icon])).toEqual([
    ['Copy text', Copy],
    ['Dismiss', X],
  ])
  menu.items[0].action?.()
  await drain()
  expect(copied).toEqual([target.text])
  expect(dismissed()).toBe(0)
  expect(toasts.getState()[0]?.text).toBe('Copied')
  menu.items[1].action?.()
  await drain()
  expect(dismissed()).toBe(1)
  expect(copied).toHaveLength(1)
  const { entries } = await log.read()
  expect(entries).toHaveLength(2)
  expect(entries.every(e => !e.target && !e.args && !e.text)).toBe(true)
  expect((await log.export('json')).text).not.toContain('for the recipient only')
  expect(JSON.stringify([menu, toasts.getState()])).not.toContain('for the recipient only')
})

test('a refused clipboard write reports failure without echoing or dismissing the reply', async () => {
  const { ctx, dismissed, toasts } = reply()
  setSharing({ ...sharing(), copyText: async () => false })
  menuItems(ctx())[0].action?.()
  await drain()
  expect(toasts.getState()[0]).toMatchObject({
    kind: 'fail',
    text: "Couldn't copy. Your browser blocked it.",
  })
  expect(dismissed()).toBe(0)
})

test('a private reply has no shared message context and never reaches extension callbacks', async () => {
  const { ctx } = reply()
  let inspected = false
  const extension = 'example.inspect_reply'
  own(
    defineAction({
      id: extension,
      title: 'Inspect',
      scope: 'message',
      targets: ['private_reply'],
      available: () => {
        inspected = true
        return true
      },
      run: () => {},
    }),
    off => off()
  )
  const menu = ctx()
  expect([menu.server, menu.channel, menu.dm, menu.message, menu.member, menu.list]).toEqual(
    Array(6).fill(null)
  )
  expect(actionsFor(menu).map(a => a.id)).toEqual([
    'private_reply_copy_text',
    'private_reply_dismiss',
  ])
  expect(itemFor('message_copy_text', menu)).toBeNull()
  expect(itemFor(extension, menu)).toBeNull()
  expect(await runAction(extension, menu)).toBe(false)
  expect(paletteCommands(ctx('palette'))).toEqual([])
  for (const via of ['key', 'bar', 'button'] as const) expect(actionsFor(ctx(via))).toEqual([])
  expect(inspected).toBe(false)
})

test('blank replies only offer dismissal and a previous session cannot copy or dismiss', () => {
  expect(menuItems(reply('   ').ctx()).map(row => row.label)).toEqual(['Dismiss'])
  const { acct, ctx, copied, dismissed } = reply()
  const items = menuItems(ctx())
  acct.lifetime.endSession()
  for (const item of items) item.action?.()
  expect(copied).toEqual([])
  expect(dismissed()).toBe(0)
})

test('removing a private reply closes its menu and revokes both actions before logging', async () => {
  const { acct, target, row, ctx, copied, dismissed } = reply()
  const log = own(await CommandLog.open(acct, memoryRecords()), log => log.remove())
  openActionMenu(10, 20, target, {}, acct)
  const items = acct.store.getState().contextMenu!.items
  row.abort()
  expect(acct.store.getState().contextMenu).toBeNull()
  expect(menuItems(ctx())).toEqual([])
  for (const item of items) item.action?.()
  await drain()
  expect(copied).toEqual([])
  expect(dismissed()).toBe(0)
  expect((await log.read()).entries).toEqual([])
})

test('a replaced answer cannot act on the next reply or close its menu', async () => {
  const { acct, target, row, copied, dismissed } = reply()
  openActionMenu(10, 20, target, {}, acct)
  const stale = acct.store.getState().contextMenu!.items
  const next = new AbortController()
  const replacement = { ...target, text: 'Replacement', lifetime: next.signal }
  openActionMenu(10, 20, replacement, {}, acct)
  const menu = acct.store.getState().contextMenu!
  row.abort()
  for (const item of stale) item.action?.()
  expect(acct.store.getState().contextMenu).toBe(menu)
  expect(copied).toEqual([])
  expect(dismissed()).toBe(0)
  menu.items[0].action?.()
  await drain()
  expect(copied).toEqual(['Replacement'])
  next.abort()
  expect(acct.store.getState().contextMenu).toBeNull()
})
