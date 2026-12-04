import { describe, expect, test } from 'bun:test'
import { appDefaults } from '../keybinds'
import { VISITS_KEPT, visitList } from '../visits'
import { bindLabel } from '../voice_input'

describe('the places viewed', () => {
  test('back and forward walk them; a new place drops what was ahead', () => {
    const v = visitList<string>((a, b) => a === b)
    for (const at of ['a', 'b', 'c']) v.note(at)
    expect(v.back()).toBe('b')
    expect(v.back()).toBe('a')
    expect(v.back()).toBeNull()
    expect(v.forward()).toBe('b')
    v.note('d')
    expect(v.forward()).toBeNull()
    expect(v.back()).toBe('b')
  })

  test('arriving at the place gone back to keeps the places ahead', () => {
    const v = visitList<string>((a, b) => a === b)
    for (const at of ['a', 'b', 'c']) v.note(at)
    v.note(v.back() ?? '')
    expect(v.forward()).toBe('c')
  })

  test('keeps the newest ones', () => {
    const v = visitList<number>((a, b) => a === b)
    for (let i = 0; i < VISITS_KEPT + 5; i += 1) v.note(i)
    let first = v.current()
    while (v.back() !== null) first = v.current()
    expect(first).toBe(5)
  })

  test('the keys are the browser history keys, bound in the desktop app only', () => {
    expect(appDefaults({ apple: false, desktop: false }).historyBack).toEqual([])
    const pc = appDefaults({ apple: false, desktop: true })
    expect(pc.historyBack.map(b => bindLabel(b, false))).toEqual(['Alt+Left'])
    expect(pc.historyForward.map(b => bindLabel(b, false))).toEqual(['Alt+Right'])
    const mac = appDefaults({ apple: true, desktop: true })
    expect(mac.historyBack.map(b => bindLabel(b, true))).toEqual(['Cmd+['])
  })
})
