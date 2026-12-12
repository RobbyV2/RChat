import { expect, test } from 'bun:test'
import { layerAbove, markLayer, tabWrap } from '../layer_focus'

test('Tab wraps at the ends of the page and brings focus in from outside it', () => {
  expect(tabWrap(-1, 4, false)).toBe(0)
  expect(tabWrap(-1, 4, true)).toBe(3)
  expect(tabWrap(3, 4, false)).toBe(0)
  expect(tabWrap(0, 4, true)).toBe(3)
  expect(tabWrap(1, 4, false)).toBeNull()
  expect(tabWrap(2, 4, true)).toBeNull()
  expect(tabWrap(-1, 0, false)).toBeNull()
})

test('a nested panel owns its keys until it leaves, including when the outer panel unmounts first', () => {
  const inner = { contains: (node: Element) => node === inner } as Element
  const outer = { contains: (node: Element) => node === outer || node === inner } as Element
  const leaveOuter = markLayer(outer)
  const leaveInner = markLayer(inner)
  try {
    expect(layerAbove(outer)).toBe(true)
    expect(layerAbove(inner)).toBe(false)
    leaveOuter()
    expect(layerAbove(inner)).toBe(false)
  } finally {
    leaveInner()
    leaveOuter()
  }
  expect(layerAbove(outer)).toBe(false)
})

