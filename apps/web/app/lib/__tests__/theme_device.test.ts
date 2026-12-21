import { describe, expect, test } from 'bun:test'
import { parseTheme } from '../theme/device'

describe('parseTheme', () => {
  test('reads all built-in modes, dark for unknown values, and null when nothing is kept', () => {
    expect(parseTheme('light')).toBe('light')
    expect(parseTheme('dark')).toBe('dark')
    expect(parseTheme('black')).toBe('black')
    expect(parseTheme('sepia')).toBe('dark')
    expect(parseTheme(null)).toBeNull()
  })
})
