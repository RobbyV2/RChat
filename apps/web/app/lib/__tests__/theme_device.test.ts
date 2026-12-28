import { describe, expect, test } from 'bun:test'
import { runInNewContext } from 'node:vm'
import RootLayout, { viewport } from '../../layout'
import manifest from '../../manifest'
import { parseTheme } from '../theme/device'
import { THEME_KEY } from '../theme/defaults'
import { ACTIVE_THEME_CSS_KEY, ACTIVE_THEME_ID_KEY, ACTIVE_THEME_KEY } from '../theme/library'

describe('parseTheme', () => {
  test('reads built-in modes, Black for unknown values, and null when nothing is kept', () => {
    expect(parseTheme('light')).toBe('light')
    expect(parseTheme('dark')).toBe('dark')
    expect(parseTheme('black')).toBe('black')
    expect(parseTheme('sepia')).toBe('black')
    expect(parseTheme(null)).toBeNull()
  })
})

function firstPaint(values: Record<string, string> | null) {
  const root = RootLayout({ children: null })
  const script = root.props.children.props.children[0].props.dangerouslySetInnerHTML.__html
  const dataset = { theme: root.props['data-theme'] }
  const styles: { id: string; textContent: string }[] = []
  let color = viewport.themeColor
  runInNewContext(script, {
    window: { __RCHAT_DESKTOP__: { os: 'android' } },
    localStorage: {
      getItem: (key: string) => {
        if (!values) throw new Error('Storage unavailable')
        return values[key] ?? null
      },
    },
    document: {
      documentElement: { dataset },
      querySelector: () => ({
        setAttribute: (_: string, value: string) => {
          color = value
        },
      }),
      createElement: () => ({}),
      head: { appendChild: (style: { id: string; textContent: string }) => styles.push(style) },
    },
  })
  return { dataset, color, styles }
}

test('fresh HTML, the installed PWA and the first paint agree even without storage', () => {
  expect(RootLayout({ children: null }).props['data-theme']).toBe('black')
  expect(viewport.themeColor).toBe('#000000')
  expect(manifest()).toMatchObject({ theme_color: '#000000', background_color: '#000000' })
  for (const storage of [null, {}, { [THEME_KEY]: 'sepia' }, { [THEME_KEY]: 'constructor' }])
    expect(firstPaint(storage)).toMatchObject({
      dataset: { theme: 'black', chrome: 'android' },
      color: '#000000',
    })
})

test('the prepaint script keeps explicit themes and applies only matching cached custom CSS', () => {
  for (const [theme, color] of [
    ['light', '#fef7ff'],
    ['dark', '#141218'],
    ['black', '#000000'],
  ]) {
    const saved = { [THEME_KEY]: theme }
    expect(firstPaint(saved)).toMatchObject({ dataset: { theme }, color })
    const css = ':root{--color-primary:#abcdef}'
    const active = {
      ...saved,
      [ACTIVE_THEME_CSS_KEY]: css,
      [ACTIVE_THEME_ID_KEY]: 'custom',
      [ACTIVE_THEME_KEY]: 'custom',
    }
    expect(firstPaint(active)).toMatchObject({
      dataset: { theme, rchatCustomTheme: 'custom' },
      styles: [{ id: 'rchat-custom-theme', textContent: css }],
    })
    expect(firstPaint({ ...active, [ACTIVE_THEME_KEY]: 'other' }).styles).toEqual([])
  }
})
