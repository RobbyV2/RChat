import { expect, test } from 'bun:test'
import {
  addSpan,
  applyUpdate,
  emptyCopy,
  gaps,
  trimNewest,
  type Snapshot,
} from '../offline/copy_layout'
import { decodePage, encodePage, packPages, unpackPage } from '../offline/page_codec'
import { msg, user } from './fixtures'

const quote = (id: number) => ({
  id,
  content: 'previous',
  author: user('eve'),
  has_media: false,
  deleted: false,
  mention: true,
  forward: null,
})

test('a view never claims coverage and a walk keeps the first cursor', () => {
  let state = emptyCopy('c:1', 'manual')
  state = applyUpdate(state, { kind: 'viewed', rows: [msg(28)] })
  expect(state.spans).toEqual([])
  state = applyUpdate(state, {
    kind: 'page',
    rows: [msg(23)],
    span: [20, 30],
    cursor: 'first',
    floor: 10,
    floorId: 10,
  })
  expect(state.rows.map(m => m.id)).toEqual([23])
  state = applyUpdate(state, {
    kind: 'page',
    rows: [msg(13)],
    span: [0, 19],
    cursor: 'later',
    floor: 10,
    floorId: 10,
  })
  expect(state.cursor).toBe('first')
  expect(state.spans).toEqual([[0, 30]])
  state = applyUpdate(state, {
    kind: 'page',
    rows: [msg(32)],
    span: [31, 32],
    cursor: 'later',
    floor: null,
    floorId: null,
  })
  expect(gaps(state.spans, 0, 32)).toEqual([[0, 9]])
  const moved = applyUpdate(state, {
    kind: 'changes',
    rows: [msg(13, { content: 'stale' }), msg(15)],
    cursor: 'last',
    deleted: [23],
    touched: new Set([13]),
  })
  expect(moved.rows.map(m => [m.id, m.content])).toEqual([
    [13, 'hi'],
    [15, 'hi'],
    [32, 'hi'],
  ])
})

test('withdrawals remove all secondary text and only remove a referenced quote from a reply', () => {
  const start: Snapshot = {
    ...emptyCopy('c:1', 'manual'),
    rows: [
      msg(1, { content: 'gone' }),
      msg(2, { reply_to: quote(1) }),
      msg(3, { thread_root_id: 1 }),
    ],
  }
  const denied = applyUpdate(start, { kind: 'denied' })
  expect(denied.rows).toEqual(start.rows)
  expect(applyUpdate({ ...start, mode: 'auto' }, { kind: 'denied' }).rows).toEqual([])
  const next = applyUpdate(denied, {
    kind: 'withdraw',
    deleted: [],
    text: [1],
    refs: [2],
    cursor: 'changed',
  })
  expect(JSON.stringify(next.rows)).not.toContain('gone')
  expect(next.rows[1]).toEqual(msg(2))
  const drop = applyUpdate(next, {
    kind: 'withdraw',
    deleted: [1],
    text: [],
    refs: [],
    cursor: 'deleted',
  })
  expect(drop.rows.map(row => row.id)).toEqual([2])
  expect(applyUpdate(start, { kind: 'trim', keep: 0 })).toBe(start)
  expect(trimNewest(start.rows, 1).rows).toEqual([start.rows[1]])
  expect(trimNewest(start.rows, 0).rows).toEqual([])
})

test('cross-scope pages, forged extension fields and disappearing messages fail closed', () => {
  const start = emptyCopy('c:1', 'auto')
  expect(() => applyUpdate(start, { kind: 'viewed', rows: [msg(2, { channel_id: 2 })] })).toThrow()
  expect(applyUpdate(start, { kind: 'viewed', rows: [msg(4, { expires_at: 99 })] }).rows).toEqual(
    []
  )
  const p = encodePage([msg(4)])
  p.m[0].x = { id: 10, expires_at: null }
  expect(() => decodePage(JSON.stringify(p))).toThrow()
  p.m[0].x = { expires_at: null }
  p.m[0].a = -1
  expect(() => decodePage(JSON.stringify(p))).toThrow()
})

test('compact pages round-trip UTF-8, a changed clock, quotes and missing optional fields', async () => {
  const rows = Array.from({ length: 120 }, (_, i) =>
    msg(i + 1, {
      content: '会話'.repeat(300),
      created_at: 400 - i,
      edited_at: 410 + i,
      reply_to: quote(1),
    })
  )
  let count = 0
  const restored = []
  for await (const page of packPages(rows)) {
    count++
    restored.push(...(await unpackPage(page)))
  }
  expect(count).toBeGreaterThan(1)
  expect(restored).toEqual(rows)
})

test('coverage remains sorted and disjoint with out of order pages', () => {
  const first = addSpan(
    [
      [1, 10],
      [20, 30],
      [40, 60],
    ],
    [11, 19]
  )
  expect(first).toEqual([
    [1, 30],
    [40, 60],
  ])
  expect(addSpan(first, [0, 100])).toEqual([[0, 100]])
  expect(gaps(first, 4, 41)).toEqual([[31, 39]])
})

test('a normal history reread retires missing rows in that list alone', () => {
  const before: Snapshot = {
    ...emptyCopy('c:1', 'auto'),
    rows: [msg(1), msg(2), msg(3, { thread_root_id: 1 }), msg(4)],
  }
  const next = applyUpdate(before, {
    kind: 'viewed',
    rows: [msg(1), msg(4)],
    range: { part: 'c:1', from: 1, to: 4 },
  })
  expect(next.rows.map(m => m.id)).toEqual([1, 3, 4])
  expect(next.spans).toEqual([])
})
