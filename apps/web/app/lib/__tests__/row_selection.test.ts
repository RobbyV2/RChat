import { expect, test } from 'bun:test'
import { pickRows, type RowSelection } from '../row_selection'

const ids = ['a', 'b', 'c', 'd', 'e']
const none: RowSelection = { keys: new Set() }
const first = pickRows(ids, none, 'd', 5)
const shift = { shiftKey: true }
test('range selection follows the anchor in both directions through a reorder', () => {
  const reverse = pickRows(ids, first, 'b', 5, shift)
  expect([...reverse.keys]).toEqual(['d', 'c', 'b'])
  const forward = pickRows(ids, reverse, 'e', 5, shift)
  expect([...forward.keys]).toEqual(['d', 'e'])
  const reordered = pickRows(['a', 'd', 'c', 'b', 'e'], forward, 'b', 5, shift)
  expect([...reordered.keys]).toEqual(['d', 'c', 'b'])
})
test('modified ranges add to an existing selection and respect the batch size', () => {
  const second = pickRows(ids, first, 'a', 5, { ctrlKey: true })
  for (const mod of [{ ctrlKey: true }, { metaKey: true }]) {
    const range = pickRows(ids, second, 'e', 3, { ...shift, ...mod })
    expect(range.keys).toEqual(new Set(['d', 'a', 'b']))
    expect(pickRows(ids, range, 'c', 3, mod)).toBe(range)
    expect(pickRows(ids, range, 'a', 3, mod).keys).toEqual(new Set(['d', 'b']))
  }
})
test('removed anchors and unknown rows never imply a range or hidden selection', () => {
  expect([...pickRows(['a', 'b'], first, 'b', 5, shift).keys]).toEqual(['b'])
  expect(pickRows(ids, first, 'missing', 5)).toBe(first)
})
