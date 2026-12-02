import { expect, test } from 'bun:test'
import {
  deleteHeldBody,
  emptySelection,
  isEmpty,
  isSelected,
  pickedIds,
  rangeTap,
  ruleAuthor,
  selectAll,
  selectAuthor,
  selectRange,
  selectedIn,
  selectionLabel,
  toggle,
  type PickRow,
  type Selection,
} from '../selection'

// Rows named by event ids, as a P2P list names them.
const row = (id: string, username: string): PickRow<string> => ({ id, author: { username } })
const list = [row('ev-a', 'kA'), row('ev-b', 'kB'), row('ev-c', 'kA'), row('ev-d', 'kC')]
const ids = (sel: Selection<string>) => selectedIn(sel, list).map(r => r.id)

test('rows named by strings are picked, ranged and unpicked like numbered ones', () => {
  let sel = emptySelection<string>('p2p:room/ch')
  expect(isEmpty(sel, list)).toBe(true)
  sel = toggle(sel, list[0])
  expect(sel.anchor).toBe('ev-a')
  sel = selectRange(sel, list, list[2])
  expect(ids(sel)).toEqual(['ev-a', 'ev-b', 'ev-c'])
  sel = toggle(sel, list[1])
  expect(ids(sel)).toEqual(['ev-a', 'ev-c'])
  expect(pickedIds(sel, [])).toEqual(['ev-a', 'ev-c'])
  expect(selectionLabel(sel, list)).toBe('2 selected')
  const tapped = rangeTap(rangeTap(emptySelection<string>('s'), list, list[3]), list, list[1])
  expect(ids(tapped)).toEqual(['ev-b', 'ev-c', 'ev-d'])
})

test('everything and one author are rules that keep what was left out by its string id', () => {
  let all = selectAll(toggle(emptySelection<string>('s'), list[0]))
  all = toggle(all, list[3])
  expect([...all.except]).toEqual(['ev-d'])
  expect(isSelected(all, row('ev-later', 'kZ'))).toBe(true)
  expect(ids(all)).toEqual(['ev-a', 'ev-b', 'ev-c'])
  let mine = selectAuthor(emptySelection<string>('s'), 'kA', list)
  expect(ruleAuthor(mine)).toBe('kA')
  mine = toggle(mine, list[2])
  expect(ids(mine)).toEqual(['ev-a'])
  mine = toggle(mine, list[1])
  expect(ids(mine)).toEqual(['ev-a', 'ev-b'])
  const counted = { ...mine, estimate: 12, atLeast: true }
  expect(selectionLabel(counted, list, 'kA')).toBe('All your messages selected (at least 13)')
  expect(selectionLabel({ ...counted, atLeast: false }, list, 'kB')).toBe(
    'All from this person selected (about 12)'
  )
  expect(deleteHeldBody(1, 'in #general', false)).toBe(
    'Delete all messages you can delete in #general? At least 1 message is deleted.'
  )
  expect(deleteHeldBody(2, 'in this conversation', true)).toBe(
    'Delete all your messages in this conversation? At least 2 messages are deleted.'
  )
})
