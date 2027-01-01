import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChatRow, ListedRow } from '../../components/listed_row'
import { Selectable, SelectionBar } from '../../components/selection'
import { AccountProvider } from '../client/react'
import { emptySelection, toggle } from '../selection'
import { pickingFor } from '../selection_store'
import type { Message } from '../types'
import { msg, user } from './fixtures'
import { testAccount } from './test_account'

const on = new Proxy({}, { get: () => () => {} }) as never

test('the selection bar reads rows only when its own list is selecting', () => {
  const account = testAccount('alice')
  const { store } = account
  const messages = [msg(1), msg(2), msg(3)]
  const source = pickingFor(account, 'c1')
  const key = source.key
  let calls = 0
  source.key = m => {
    calls++
    return key(m)
  }
  const draw = (scope: string | null, sheet = false) => {
    store.setState({
      messages: { c1: messages },
      selection: scope ? toggle(emptySelection(scope), messages[0]) : null,
    })
    Object.assign(store.getInitialState(), store.getState())
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <SelectionBar scope="c1" sheet={sheet} />
      </AccountProvider>
    )
  }
  expect(draw(null)).toBe('')
  expect(draw('t1')).toBe('')
  expect(calls).toBe(0)
  expect(draw('c1')).toContain('1 selected')
  expect(draw('c1', true)).toContain('Select range')
  expect(calls).toBeGreaterThan(0)
})

test('a row shows its selection only in its own list and while eligible', () => {
  const account = testAccount('alice')
  const other = msg(7, { author: user('bob'), channel_id: null, dm_id: 1 })
  const draw = (m: Message, scope = 'd1') =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <Selectable m={m} scope={scope}>
          text
        </Selectable>
      </AccountProvider>
    )
  const state = account.store.getInitialState()
  state.selection = toggle(emptySelection('d1'), other)
  expect(draw(other)).toContain('data-selected=""')
  expect(draw({ ...other, id: 8 })).toContain('aria-label="Select message"')
  expect(draw(other, 'd2')).not.toContain('data-selected')
  expect(draw({ ...other, kind: 'call' })).toBe('text')
  expect(draw({ ...other, kind: 'call', author: user('alice') })).toContain('data-selected=""')
  state.guest = true
  expect(draw(other)).toBe('text')
})

test('a conversation row is the listed row inside its selection frame, alone without a place', () => {
  const m = msg(7, { author: user('bob'), content: 'hello' })
  const flags = {
    server: null,
    mentioned: false,
    editing: false as const,
    canEdit: false,
    canReply: true,
    canForward: true,
    thread: null,
    canDelete: false,
    canReact: true,
    canUnreact: true,
    canPin: false,
  }
  const row = renderToStaticMarkup(
    <ChatRow scope="c1" place={undefined} m={m} {...flags} divider={false} flash={false} on={on} />
  )
  const plain = renderToStaticMarkup(
    <Selectable m={m} scope="c1">
      <ListedRow m={m} first last {...flags} divider={false} flash={false} on={on} />
    </Selectable>
  )
  expect(row).toBe(plain)
  expect(row).toContain('hello')
})
