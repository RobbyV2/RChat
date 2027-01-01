import { expect, test } from 'bun:test'
import { pickRows, rowOrder, selectedRows, type RowSelection } from '../row_selection'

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
    expect([...range.keys]).toEqual(['a', 'd', 'b'])
    expect(selectedRows(rowOrder(ids), range.keys, 3)).toEqual(['a', 'b', 'd'])
    expect(pickRows(ids, range, 'c', 3, mod)).toBe(range)
    expect(pickRows(ids, range, 'a', 3, mod).keys).toEqual(new Set(['d', 'b']))
  }
})
test('removed anchors and unknown rows never imply a range or hidden selection', () => {
  expect([...pickRows(['a', 'b'], first, 'b', 5, shift).keys]).toEqual(['b'])
  expect(pickRows(ids, first, 'missing', 5)).toBe(first)
})

test('the order stays live across equivalent lists and changes when eligibility or position changes', () => {
  const order = rowOrder(['one', 'two', 'one', 'three'])
  expect(order.ids).toEqual(['one', 'two', 'three'])
  expect(order.index.get('three')).toBe(2)
  expect(rowOrder([...order.ids], order)).toBe(order)
  expect(rowOrder(['one', 'one', 'two', 'three'], order)).toBe(order)
  const moved = rowOrder(['one', 'three', 'two'], order)
  expect(moved).not.toBe(order)
  expect(moved.index.get('three')).toBe(1)
  const changed = rowOrder(['one', 'three', 'four'], moved)
  expect(changed).not.toBe(moved)
  expect(changed.index.has('two')).toBe(false)
  expect(moved.index.get('two')).toBe(2)
  expect(rowOrder([], changed).ids).toEqual([])
})

test('a capped reverse range files only eligible rows in display order after a refresh', () => {
  const list = Array.from({ length: 5000 }, (_, i) => String(i))
  const order = rowOrder(list)
  const anchor = pickRows(order, none, '4999', 100)
  const range = pickRows(order, anchor, '0', 100, shift)
  expect(selectedRows(order, range.keys, 100)).toEqual(list.slice(-100))
  const refreshed = rowOrder(['4999', '0', '4900', '4998'], order)
  expect(selectedRows(refreshed, range.keys, 2)).toEqual(['4999', '4900'])
  const added = pickRows(refreshed, range, '0', 100, { ctrlKey: true })
  expect(selectedRows(refreshed, added.keys, 100)).toEqual(refreshed.ids)
  expect(added.keys.size).toBe(4)
})
