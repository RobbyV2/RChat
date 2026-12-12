import { describe, expect, test } from 'bun:test'
import { menuMatch, placeMenu } from '../menu_navigation'

describe('menu type-ahead', () => {
  const items = ['Move', 'Reply', 'Report', 'Édit', 'Remove'].map(label => ({ label }))

  test('cycles on a repeated initial and keeps a prefix together', () => {
    const hit = menuMatch(items, 0, 'R', 100, null)!
    expect(hit.index).toBe(1)
    expect(menuMatch(items, hit.index, 'r', 180, hit.typing)?.index).toBe(2)
    const next = menuMatch(items, hit.index, 'e', 180, hit.typing)!
    expect(next.index).toBe(1)
    expect(menuMatch(items, next.index, 'm', 210, next.typing)?.index).toBe(4)
    expect(menuMatch(items, 4, 'r', 220, hit.typing)?.index).toBe(1)
  })

  test('forgets stale keys, handles accent folding and leaves Space to activation', () => {
    const hit = menuMatch(items, 0, 'r', 100, null)!
    expect(menuMatch(items, 1, 'e', 900, hit.typing)?.index).toBe(3)
    expect(menuMatch(items, 3, 'x', 960, hit.typing)?.index).toBe(-1)
    expect(menuMatch(items, 0, ' ', 0, null)).toBeNull()
    expect(menuMatch(items, 0, 'Enter', 0, null)).toBeNull()
    expect(menuMatch(items, 0, 'Dead', 0, null)).toBeNull()
  })
})

describe('menu placement inside the app', () => {
  const area = { left: 20, top: 32, width: 600, height: 480 }
  const size = { width: 160, height: 100 }

  test('clamps both corners and keeps origins relative to the actual panel', () => {
    expect(placeMenu({ x: 0, y: 10 }, size, area)).toEqual({
      left: 8,
      top: 8,
      transformOrigin: '0px 0px',
    })
    expect(placeMenu({ x: 620, y: 512 }, size, area)).toEqual({
      left: 432,
      top: 372,
      transformOrigin: '160px 100px',
    })
    expect(placeMenu({ x: 300, y: 120 }, size, area, true).left).toBe(120)
  })

  test('flyouts follow the reading direction and flip before overlapping the parent', () => {
    const row = { left: 240, top: 100, width: 120, height: 40 }
    expect(placeMenu({ beside: row }, size, area)).toEqual({
      left: 340,
      top: 62,
      transformOrigin: '0px 26px',
    })
    expect(placeMenu({ beside: row }, size, area, true).left).toBe(60)
    expect(placeMenu({ beside: { ...row, left: 452 } }, size, area).left).toBe(272)
    expect(placeMenu({ beside: { ...row, left: 30 } }, size, area, true).left).toBe(130)
  })
})
