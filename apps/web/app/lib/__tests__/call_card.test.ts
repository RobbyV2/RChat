import { describe, expect, test } from 'bun:test'
import {
  CALL_CARD_PLACE,
  CALL_KEYS_AFTER_MS,
  CARD_FAR,
  CARD_STEP,
  callKeyAction,
  nudged,
  placeInside,
} from '../call_card'
import { answerKey, conflicts, declineKey } from '../shortcuts'

const view = { width: 1280, height: 800 }
const card = { width: 288, height: 300 }

describe('where the call card sits', () => {
  test('a place inside the window stays, one outside moves to its edge', () => {
    expect(placeInside({ x: 100, y: 200 }, card, view, 0)).toEqual({ x: 100, y: 200 })
    expect(placeInside({ x: -50, y: -50 }, card, view, 0)).toEqual({ x: 0, y: 0 })
    expect(placeInside({ x: 5000, y: 5000 }, card, view, 0)).toEqual({ x: 992, y: 500 })
    expect(placeInside({ x: 10.6, y: 20.4 }, card, view, 0)).toEqual({ x: 11, y: 20 })
  })

  test('it stays below the top of the app, and in a window smaller than the card at its corner', () => {
    expect(placeInside({ x: 100, y: 10 }, card, view, 32)).toEqual({ x: 100, y: 32 })
    expect(placeInside({ x: 100, y: 700 }, card, { width: 200, height: 250 }, 32)).toEqual({
      x: 0,
      y: 32,
    })
  })

  test('arrow keys move it a step, with Shift a long one, and other keys not at all', () => {
    const at = { x: 100, y: 100 }
    expect(nudged(at, 'ArrowLeft', false)).toEqual({ x: 100 - CARD_STEP, y: 100 })
    expect(nudged(at, 'ArrowRight', true)).toEqual({ x: 100 + CARD_FAR, y: 100 })
    expect(nudged(at, 'ArrowUp', false)).toEqual({ x: 100, y: 100 - CARD_STEP })
    expect(nudged(at, 'ArrowDown', true)).toEqual({ x: 100, y: 100 + CARD_FAR })
    expect(nudged(at, 'Enter', false)).toBeNull()
  })
})

describe('the saved place', () => {
  test('round trips, and nothing saved or nonsense is the default place', () => {
    expect(CALL_CARD_PLACE.decode(CALL_CARD_PLACE.encode({ x: 40, y: 90 }))).toEqual({
      x: 40,
      y: 90,
    })
    for (const raw of [null, 'x', '{}', '{"v":1}', '{"v":1,"x":-4,"y":2}', '{"v":2,"x":1,"y":2}'])
      expect(CALL_CARD_PLACE.decode(raw)).toBeNull()
    expect(CALL_CARD_PLACE.decode(CALL_CARD_PLACE.encode(null))).toBeNull()
  })
})

describe('the keys of an incoming call', () => {
  const press = (key: string, mods: { ctrl?: boolean; meta?: boolean; shift?: boolean } = {}) => ({
    key,
    ctrlKey: mods.ctrl ?? false,
    metaKey: mods.meta ?? false,
    shiftKey: mods.shift ?? false,
    altKey: false,
    isComposing: false,
  })

  test('Ctrl or Cmd with Enter accepts, with Shift and Backspace declines', () => {
    expect(answerKey(press('Enter', { ctrl: true }))).toBe(true)
    expect(answerKey(press('Enter', { meta: true }))).toBe(true)
    expect(declineKey(press('Backspace', { ctrl: true, shift: true }))).toBe(true)
    expect(declineKey(press('Backspace', { meta: true, shift: true }))).toBe(true)
  })

  test('the plain keys, Send later and an unfinished composition do neither', () => {
    expect(answerKey(press('Enter'))).toBe(false)
    expect(answerKey(press('Enter', { ctrl: true, shift: true }))).toBe(false)
    expect(answerKey({ ...press('Enter', { ctrl: true }), isComposing: true })).toBe(false)
    expect(declineKey(press('Backspace', { ctrl: true }))).toBe(false)
    expect(declineKey(press('Backspace', { shift: true }))).toBe(false)
  })

  test('they act once the card has shown a moment, never while typing or held down', () => {
    const accept = press('Enter', { ctrl: true })
    const decline = press('Backspace', { ctrl: true, shift: true })
    const later = CALL_KEYS_AFTER_MS
    expect(callKeyAction({ ...accept, repeat: false }, false, later)).toBe('accept')
    expect(callKeyAction({ ...decline, repeat: false }, false, later)).toBe('decline')
    expect(callKeyAction({ ...accept, repeat: false }, false, later - 1)).toBeNull()
    expect(callKeyAction({ ...accept, repeat: false }, true, later)).toBeNull()
    expect(callKeyAction({ ...decline, repeat: false }, true, later)).toBeNull()
    expect(callKeyAction({ ...accept, repeat: true }, false, later)).toBeNull()
    expect(callKeyAction({ ...press('Enter'), repeat: false }, false, later)).toBeNull()
  })

  test('no other shortcut shares their keys', () => {
    expect(conflicts()).toEqual([])
  })
})
