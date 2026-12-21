import { describe, expect, test } from 'bun:test'
import { cssForTheme, parseThemeColor, parseVsCodeTheme } from '../theme/vscode'

const SAMPLE = `{
  // JSONC comments and trailing commas are common in VS Code themes.
  "name": "RChat Test Theme",
  "type": "dark",
  "colors": {
    "editor.background": "#101820",
    "editor.foreground": "rgb(220, 230, 240)",
    "focusBorder": "#ff8800",
    "sideBar.background": "#18222c",
  },
  "tokenColors": [
    { "scope": "keyword.control", "settings": { "foreground": "#ff8800" } },
    { "scope": "string", "settings": { "foreground": "#80cbc4" } },
  ],
}`

describe('VS Code theme importer', () => {
  test('parses JSONC comments, colors, and token scopes', () => {
    const theme = parseVsCodeTheme(SAMPLE, 'test-theme.jsonc')
    expect(theme.label).toBe('RChat Test Theme')
    expect(theme.appearance).toBe('dark')
    expect(theme.colors['--color-surface-container-lowest']).toBe('#101820')
    expect(theme.colors['--color-primary']).toBe('#ff8800')
    expect(theme.syntax?.keyword).toBe('#ff8800')
    expect(theme.syntax?.string).toBe('#80cbc4')
  })

  test('accepts hex, rgb percentages, and display-p3 colors', () => {
    expect(parseThemeColor('#abcd')).toEqual({ r: 170, g: 187, b: 204, a: 0.8666666666666667 })
    expect(parseThemeColor('rgb(50% 25% 0% / 50%)')).toEqual({ r: 127.5, g: 63.75, b: 0, a: 0.5 })
    const p3 = parseThemeColor('color(display-p3 1 0 0)')
    expect(p3).not.toBeNull()
    expect(p3!.r).toBeGreaterThan(250)
    expect(p3!.g).toBeLessThan(20)
  })

  test('rejects themes without an editor background', () => {
    expect(() => parseVsCodeTheme('{ "colors": { "focusBorder": "#fff" } }')).toThrow(
      'editor.background'
    )
  })

  test('rejects oversized theme files before parsing', () => {
    expect(() => parseVsCodeTheme(' '.repeat(1_000_001))).toThrow('1 MB maximum')
  })

  test('CSS output only contains validated custom properties', () => {
    const theme = parseVsCodeTheme(SAMPLE)
    const css = cssForTheme({
      ...theme,
      id: 'safe-theme";body{display:none}',
      colors: { ...theme.colors, 'body { color: red }': 'red' },
      syntax: { keyword: '#ff8800', bad: 'var(--evil)' },
    })
    expect(css).toContain('data-rchat-custom-theme="safe-themebodydisplaynone"')
    expect(css).not.toContain('display:none')
    expect(css).not.toContain('--evil')
  })
})
