import { expect, test } from 'bun:test'
import { deriveTitle, hot, page } from '../forum/rank'

test('forum ranking uses the stored hot formula and keeps pins first', () => {
  expect(hot(1, 1_134_028_003)).toBe(0)
  expect(deriveTitle('  ## Café  \nsecond')).toBe('Café')
  expect(
    page(
      [
        { id: 1, createdSecs: 100, lastActivitySecs: 100, replies: 0, score: 0, hot: 0, pin: 1 },
        { id: 3, createdSecs: 110, lastActivitySecs: 110, replies: 0, score: 0, hot: 0, pin: 1 },
        { id: 2, createdSecs: 200, lastActivitySecs: 300, replies: 2, score: 3, hot: 0, pin: null },
      ],
      'activity',
      { now: 400, limit: 10 }
    )
  ).toEqual({ pinned: [3, 1], ids: [2] })
})
