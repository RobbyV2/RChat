import { describe, expect, test } from 'bun:test'
import { moveRowFocus } from '../row_focus'
import { ROW_MOVES, rowAfter, rowKeyAct, type RowKeyAct } from '../row_keys'
import { SHORTCUTS, conflicts } from '../shortcuts'

const press = (
  key: string,
  held: Partial<Record<'ctrl' | 'meta' | 'shift' | 'alt' | 'repeat', boolean>> = {}
) =>
  rowKeyAct({
    key,
    ctrlKey: held.ctrl ?? false,
    metaKey: held.meta ?? false,
    shiftKey: held.shift ?? false,
    altKey: held.alt ?? false,
    repeat: held.repeat ?? false,
  })

describe('the keys of a message with the keyboard focus', () => {
  test('arrows and paging keys move along the list', () => {
    const moves = ['ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'].map(key =>
      press(key)
    )
    expect(moves).toEqual(ROW_MOVES.map(to => ({ kind: 'move', to })))
  })

  test('letters run the actions of the message, in either case', () => {
    const acts: [string, RowKeyAct['kind']][] = [
      ['e', 'edit'],
      ['r', 'reply'],
      ['f', 'forward'],
      ['t', 'thread'],
      ['p', 'pin'],
      ['+', 'react'],
      ['=', 'react'],
    ]
    for (const [key, kind] of acts) {
      expect(press(key)).toEqual({ kind } as RowKeyAct)
      expect(press(key.toUpperCase())).toEqual({ kind } as RowKeyAct)
    }
    expect(press('+', { shift: true })).toEqual({ kind: 'react' })
  })

  test('delete asks first unless Shift is held', () => {
    expect(press('Backspace')).toEqual({ kind: 'delete', skipConfirm: false })
    expect(press('Delete')).toEqual({ kind: 'delete', skipConfirm: false })
    expect(press('Backspace', { shift: true })).toEqual({ kind: 'delete', skipConfirm: true })
  })

  test('holding Delete or Backspace cannot delete the next focused row', () => {
    for (const key of ['Delete', 'Backspace']) {
      expect(press(key, { repeat: true })).toBeNull()
      expect(press(key, { repeat: true, shift: true })).toBeNull()
    }
    expect(press('ArrowDown', { repeat: true })).toEqual({ kind: 'move', to: 'down' })
  })

  test('only paging measures the row height', () => {
    let reads = 0
    let focused = -1
    const rows: HTMLElement[] = Array.from(
      { length: 8 },
      (_, i) =>
        ({
          closest: () => ({
            querySelectorAll: () => rows,
            parentElement: { closest: () => ({ clientHeight: 100 }) },
          }),
          get offsetHeight() {
            reads++
            return 20
          },
          focus: () => {
            focused = i
          },
          scrollIntoView: () => {},
        }) as unknown as HTMLElement
    )
    for (const move of ROW_MOVES) {
      moveRowFocus(rows[3], move)
      expect(focused).toBe(rowAfter(3, rows.length, move, 4))
    }
    expect(reads).toBe(2)
  })

  test('Alt+Enter marks unread, Enter and the menu keys open the menu, Escape leaves', () => {
    expect(press('Enter', { alt: true })).toEqual({ kind: 'unread' })
    expect(press('Enter')).toEqual({ kind: 'menu' })
    expect(press('ContextMenu')).toEqual({ kind: 'menu' })
    expect(press('F10', { shift: true })).toEqual({ kind: 'menu' })
    expect(press('Escape')).toEqual({ kind: 'leave' })
  })

  test('the copy key copies, on either modifier', () => {
    expect(press('c', { ctrl: true })).toEqual({ kind: 'copy' })
    expect(press('C', { meta: true })).toEqual({ kind: 'copy' })
  })

  test('keys held with other modifiers, and every other key, stay the app’s', () => {
    const others = [
      press('r', { ctrl: true }),
      press('e', { alt: true }),
      press('R', { shift: true }),
      press('ArrowUp', { alt: true }),
      press('ArrowDown', { shift: true }),
      press('Enter', { alt: true, ctrl: true }),
      press('c', { ctrl: true, shift: true }),
      press('k', { ctrl: true }),
      press('Tab'),
      press('a'),
      press('F10'),
    ]
    expect(others).toEqual(others.map(() => null))
  })

  test('a move stays inside the list', () => {
    expect(rowAfter(3, 10, 'up', 4)).toBe(2)
    expect(rowAfter(3, 10, 'down', 4)).toBe(4)
    expect(rowAfter(0, 10, 'up', 4)).toBe(0)
    expect(rowAfter(9, 10, 'down', 4)).toBe(9)
    expect(rowAfter(3, 10, 'first', 4)).toBe(0)
    expect(rowAfter(3, 10, 'last', 4)).toBe(9)
    expect(rowAfter(5, 10, 'pageUp', 4)).toBe(1)
    expect(rowAfter(2, 10, 'pageUp', 4)).toBe(0)
    expect(rowAfter(5, 10, 'pageDown', 4)).toBe(9)
    expect(rowAfter(5, 10, 'pageDown', 0)).toBe(6)
    expect(rowAfter(-1, 10, 'down', 4)).toBe(0)
    expect(rowAfter(0, 0, 'down', 4)).toBe(-1)
  })

  test('every key the list takes is listed among the shortcuts, with no conflict', () => {
    const listed = SHORTCUTS.filter(s => s.where === 'focused').map(s => s.keys)
    expect(listed).toEqual([
      'Up / Down',
      'Home / End',
      'PageUp / PageDown',
      'R',
      'E',
      'F',
      'T',
      'P',
      '+',
      'Backspace',
      'Mod+C',
      'Alt+Enter',
      'Enter',
      'Escape',
    ])
    expect(conflicts()).toEqual([])
    expect(SHORTCUTS.some(s => s.where === 'messages' && s.keys === 'Alt+Click')).toBe(true)
  })
})
