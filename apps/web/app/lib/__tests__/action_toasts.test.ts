import { expect, test } from 'bun:test'
import { createActionToasts } from '../client/action_toasts'

test('a window keeps the three newest action outcomes and dismisses a single occurrence', () => {
  const toasts = createActionToasts()
  toasts.ok('First')
  toasts.ok('Copied')
  toasts.fail('Copy failed')
  toasts.ok('Copied')
  const rows = toasts.store.getState()
  expect(rows.map(r => [r.kind, r.text])).toEqual([
    ['ok', 'Copied'],
    ['fail', 'Copy failed'],
    ['ok', 'Copied'],
  ])
  toasts.dismiss(rows[0].id)
  toasts.dismiss(rows[0].id)
  expect(toasts.store.getState()).toEqual(rows.slice(1))
})
