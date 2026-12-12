import { describe, expect, test } from 'bun:test'
import { choiceEntry, choiceIndex, resultIndex } from '../choice_keys'

describe('group keyboard navigation', () => {
  test('editable results leave caret shortcuts alone and stop paging at the ends', () => {
    expect(resultIndex('Home', 3, 4)).toBeNull()
    expect(resultIndex('End', 0, 4)).toBeNull()
    expect(resultIndex('ArrowLeft', 0, 4)).toBeNull()
    expect(resultIndex('ArrowDown', 3, 4)).toBe(0)
    expect(resultIndex('ArrowUp', 0, 4)).toBe(3)
    expect(resultIndex('PageDown', 0, 4)).toBe(3)
    expect(resultIndex('PageUp', 3, 4)).toBe(0)
    expect(resultIndex('PageDown', 2, 20, 5)).toBe(7)
    expect(resultIndex('PageDown', 0, 0)).toBeNull()
  })

  test('wraps in visual order without taking over page scrolling', () => {
    expect(choiceIndex('ArrowLeft', 0, 3, 'horizontal')).toBe(2)
    expect(choiceIndex('ArrowRight', 2, 3, 'horizontal')).toBe(0)
    expect(choiceIndex('ArrowRight', 0, 3, 'horizontal', true)).toBe(2)
    expect(choiceIndex('ArrowLeft', 0, 3, 'horizontal', true)).toBe(1)
    expect(choiceIndex('ArrowDown', 1, 3, 'horizontal')).toBeNull()
    expect(choiceIndex('ArrowLeft', 1, 3, 'vertical')).toBeNull()
    expect(choiceIndex('ArrowUp', 0, 3, 'vertical', true)).toBe(2)
    expect(choiceIndex('ArrowDown', 2, 3, 'both')).toBe(0)
  })

  test('resolves edges, a removed choice and an empty group', () => {
    expect(choiceIndex('End', -1, 3, 'both')).toBe(2)
    expect(choiceIndex('Home', 1, 3, 'horizontal', true)).toBe(0)
    expect(choiceIndex('ArrowLeft', -1, 3, 'both')).toBe(2)
    expect(choiceIndex('ArrowDown', 3, 3, 'both')).toBe(0)
    expect(choiceIndex('Home', 0, 0, 'vertical')).toBeNull()
    expect(choiceIndex(' ', 1, 3, 'both')).toBeNull()
  })

  test('fallback skips disabled options and treats null and zero as real choices', () => {
    const choices = [{ value: 5, disabled: true }, { value: 0 }, { value: null }]
    expect(choiceEntry(choices, 5)).toBe(1)
    expect(choiceEntry(choices, undefined)).toBe(1)
    expect(choiceEntry(choices, null)).toBe(2)
    expect(choiceEntry(choices, 0, null)).toBe(2)
    expect(choiceEntry(choices, null, 0)).toBe(1)
    expect(choiceEntry(choices, null, 5)).toBe(2)
    expect(choiceEntry(choices, null, 9)).toBe(2)
    expect(choiceEntry(choices.slice(0, 1), 5)).toBe(-1)
  })
})
