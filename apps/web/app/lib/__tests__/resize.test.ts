import { describe, expect, test } from 'bun:test'
import { BIG_STEP, KEY_STEP, clampSize, dragSize, keySize } from '../resize'
import {
  PANE_BOUNDS,
  paneVars,
  paneWidth,
  paneWidthsValue,
  parsePaneWidths,
  withPaneWidth,
} from '../pane_widths'

const b = { min: 200, max: 400, initial: 240 }
const key = (k: string, shiftKey = false) => ({ key: k, shiftKey })

describe('resize handles', () => {
  test('a size stays within its bounds; what is not a number is the initial size', () => {
    expect(clampSize(b, 120)).toBe(200)
    expect(clampSize(b, 900)).toBe(400)
    expect(clampSize(b, 250.6)).toBe(251)
    expect(clampSize(b, '300')).toBe(240)
    expect(clampSize(b, NaN)).toBe(240)
  })

  test('a drag grows the pane toward its handle edge', () => {
    expect(dragSize(b, 240, 50, 1)).toBe(290)
    expect(dragSize(b, 240, 50, -1)).toBe(200)
    expect(dragSize(b, 240, -30, -1)).toBe(270)
    expect(dragSize(b, 380, 100, 1)).toBe(400)
  })

  test('arrow keys move the handle by a step, Shift by a big one; Home and End go to the ends', () => {
    expect(keySize(b, 240, key('ArrowRight'), 'x', 1)).toBe(240 + KEY_STEP)
    expect(keySize(b, 240, key('ArrowLeft'), 'x', 1)).toBe(240 - KEY_STEP)
    expect(keySize(b, 240, key('ArrowLeft'), 'x', -1)).toBe(240 + KEY_STEP)
    expect(keySize(b, 240, key('ArrowRight', true), 'x', 1)).toBe(240 + BIG_STEP)
    expect(keySize(b, 240, key('ArrowDown'), 'y', 1)).toBe(240 + KEY_STEP)
    expect(keySize(b, 240, key('ArrowUp'), 'y', -1)).toBe(240 + KEY_STEP)
    expect(keySize(b, 240, key('Home'), 'x', 1)).toBe(200)
    expect(keySize(b, 240, key('End'), 'y', -1)).toBe(400)
    expect(keySize(b, 240, key('ArrowUp'), 'x', 1)).toBeNull()
    expect(keySize(b, 240, key('a'), 'x', 1)).toBeNull()
  })
})

describe('pane widths', () => {
  test('nothing stored, bad text or another version is every default', () => {
    for (const raw of [null, '{', '[]', JSON.stringify({ channels: 300 })])
      expect(parsePaneWidths(raw)).toEqual({})
    expect(paneWidth({}, 'channels')).toBe(PANE_BOUNDS.channels.initial)
  })

  test('each width is clamped on its own and a bad one is dropped', () => {
    expect(
      parsePaneWidths(JSON.stringify({ v: 1, channels: 9999, members: 10, panel: 'wide', x: 1 }))
    ).toEqual({ channels: PANE_BOUNDS.channels.max, members: PANE_BOUNDS.members.min })
  })

  test('a width writes and reads back; the default one is not kept', () => {
    const w = withPaneWidth({}, 'members', 333)
    expect(parsePaneWidths(paneWidthsValue(w))).toEqual({ members: 333 })
    expect(withPaneWidth(w, 'members', PANE_BOUNDS.members.initial)).toEqual({})
    expect(withPaneWidth(w, 'panel', 10_000)).toEqual({
      members: 333,
      panel: PANE_BOUNDS.panel.max,
    })
  })

  test('the shell gets every pane width in px', () => {
    expect(paneVars({ channels: 300 })).toEqual({
      '--app-pane-channels': '300px',
      '--app-pane-members': `${PANE_BOUNDS.members.initial}px`,
      '--app-pane-panel': `${PANE_BOUNDS.panel.initial}px`,
    })
  })
})
