import { expect, test } from 'bun:test'
import { chatScope, threadScope } from '../p2p/app/store'
import { watchedNow } from '../p2p/app/watched'

const thread = { room: 'r1', ch: 'c1', root: 'e1' }
const follows =
  (...scopes: string[]) =>
  (scope: string) =>
    scopes.includes(scope)

test('a message is seen in the open conversation the reader follows on a visible page', () => {
  const st = { thread: null }
  const at = { room: 'r1', ch: 'c1' }
  expect(watchedNow(st, at, true, follows(chatScope('r1', 'c1')), true)).toBe(true)
  expect(watchedNow(st, at, false, follows(chatScope('r1', 'c1')), true)).toBe(false)
  expect(watchedNow(st, at, true, follows(), true)).toBe(false)
  expect(watchedNow(st, at, true, follows(chatScope('r1', 'c1')), false)).toBe(false)
  expect(watchedNow(st, { room: 'r1' }, true, follows(chatScope('r1')), true)).toBe(true)
})

test('a thread reply is seen only in its own open thread', () => {
  const st = { thread } as never
  const reply = { room: 'r1', ch: 'c1', thread: 'e1' }
  expect(watchedNow(st, reply, false, follows(threadScope(thread)), true)).toBe(true)
  expect(watchedNow(st, { ...reply, thread: 'e2' }, true, follows(threadScope(thread)), true)).toBe(
    false
  )
  expect(watchedNow({ thread: null }, reply, true, follows(chatScope('r1', 'c1')), true)).toBe(
    false
  )
})

test('an unfocused P2P window does not suppress notifications for its open conversation', () => {
  const page = globalThis as { document?: unknown }
  const before = page.document
  try {
    let focused = false
    page.document = { visibilityState: 'visible', hasFocus: () => focused }
    const watching = () =>
      watchedNow({ thread: null }, { room: 'r1' }, true, follows(chatScope('r1')))
    expect(watching()).toBe(false)
    focused = true
    expect(watching()).toBe(true)
  } finally {
    page.document = before
  }
})
