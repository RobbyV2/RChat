import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChatRow, ListedRow } from '../../components/listed_row'
import { Selectable } from '../../components/selection'
import { msg, user } from './fixtures'

const on = new Proxy({}, { get: () => () => {} }) as never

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
