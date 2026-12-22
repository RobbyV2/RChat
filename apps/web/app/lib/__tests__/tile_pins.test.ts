import { expect, test } from 'bun:test'
import { keepPins, readPins, togglePin, writePins } from '../tile_pins'

test('tile pins are bounded, stable and round-trip through local storage', () => {
  const keys = ['a', 'b', 'c', 'd', 'e']
  let pins: string[] = []
  for (const key of keys) pins = togglePin(pins, key)
  expect(pins).toEqual(['b', 'c', 'd', 'e'])
  expect(togglePin(pins, 'c')).toEqual(['b', 'd', 'e'])
  expect(keepPins(['x', 'b', 'b', 'z'], ['b', 'z'])).toEqual(['b', 'z'])
  expect(readPins(writePins(['z', 'b']))).toEqual(['z', 'b'])
  expect(readPins('{bad')).toEqual([])
})
