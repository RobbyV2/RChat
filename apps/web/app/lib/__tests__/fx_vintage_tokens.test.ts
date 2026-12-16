import { describe, expect, test } from 'bun:test'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  FORCED_COLORS_BEVEL,
  VINTAGE_DARK,
  VINTAGE_LIGHT,
  contrast,
  faceOverrides,
  fontFaceCss,
  pairsFor,
} from '../fx/vintage_tokens'
import { themeColorTokens } from './helpers/theme_tokens'
import fonts from './fixtures/fx_font_metrics.json'

// A color token added to `globals.css` needs its vintage value in both variants.
const appTokens = themeColorTokens()

describe('vintage tokens', () => {
  test('cover every color token the app defines', () => {
    expect(appTokens.length).toBeGreaterThan(44)
    for (const t of appTokens) {
      expect([t, VINTAGE_LIGHT[t] !== undefined]).toEqual([t, true])
      expect([t, VINTAGE_DARK[t] !== undefined]).toEqual([t, true])
    }
  })
  test('light and dark define the same names, all #rrggbb', () => {
    expect(Object.keys(VINTAGE_DARK).sort()).toEqual(Object.keys(VINTAGE_LIGHT).sort())
    for (const v of [...Object.values(VINTAGE_LIGHT), ...Object.values(VINTAGE_DARK)])
      expect([v, /^#[0-9a-f]{6}$/.test(v)]).toEqual([v, true])
  })
  for (const [name, tokens] of [
    ['light', VINTAGE_LIGHT],
    ['dark', VINTAGE_DARK],
  ] as const)
    test(`${name}: every text and control pair meets WCAG 2.2 AA`, () => {
      const bad = pairsFor(tokens)
        .filter(p => p.ratio < p.min)
        .map(p => `${p.fg} on ${p.bg}: ${p.ratio.toFixed(2)} < ${p.min}`)
      expect(bad).toEqual([])
    })
  test('the contrast formula', () => {
    expect(Math.abs(contrast('#000000', '#ffffff') - 21)).toBeLessThan(5e-6)
    expect(Math.abs(contrast('#000000', '#c0c0c0') - 11.54)).toBeLessThan(0.05)
  })
})

// Every same-element `text-*` and `bg-*` pair the components use (the same variant prefix, a
// token the style maps) reaches 4.5:1 in both vintage variants. Pairs with an opacity modifier
// are left to the browser checks.
const componentPairs = () => {
  const app = fileURLToPath(new URL('../../', import.meta.url))
  const files = (readdirSync(app, { recursive: true }) as string[]).filter(
    f =>
      /^(components|lib)\//.test(f) &&
      /\.tsx?$/.test(f) &&
      !f.includes('__tests__') &&
      !f.includes('fx/')
  )
  const pairs = new Map<string, string>()
  for (const f of files) {
    const src = readFileSync(join(app, f), 'utf8')
    for (const m of src.matchAll(/(["'`])((?:(?!\1)[^\n])*)\1/g)) {
      const byVariant = new Map<string, { fg?: string; bg?: string }>()
      for (const c of m[2].split(/\s+/)) {
        const hit = /^((?:[a-z-]+:)*)(text|bg)-([a-z0-9-]+)$/.exec(c)
        if (!hit) continue
        const [, variant, kind, name] = hit
        if (!(`--color-${name}` in VINTAGE_LIGHT)) continue
        const v = byVariant.get(variant) ?? {}
        v[kind === 'text' ? 'fg' : 'bg'] = `--color-${name}`
        byVariant.set(variant, v)
      }
      for (const { fg, bg } of byVariant.values()) if (fg && bg) pairs.set(`${fg} on ${bg}`, f)
    }
  }
  return pairs
}

// The switch thumb's mark shows only once the switch is on, over `on-primary`.
const NOT_TEXT = new Set(['--color-primary on --color-outline'])

describe('class pairs the components use', () => {
  const pairs = componentPairs()
  test('the scan finds them', () => {
    expect(pairs.size).toBeGreaterThanOrEqual(25)
    expect(pairs.has('--color-outline on --color-surface-container-high')).toBe(true)
  })
  for (const [name, vintage] of [
    ['light', VINTAGE_LIGHT],
    ['dark', VINTAGE_DARK],
  ] as const)
    test(`${name}: every text pair is at least 4.5:1`, () => {
      const bad: string[] = []
      for (const [pair, file] of pairs) {
        if (NOT_TEXT.has(pair)) continue
        const [fg, bg] = pair.split(' on ')
        const got = contrast(vintage[fg], vintage[bg])
        if (got + 0.005 < 4.5) bad.push(`${pair} (${file}): ${got.toFixed(2)}`)
      }
      expect(bad).toEqual([])
    })
})

describe('pixel face metrics', () => {
  const o = faceOverrides(fonts.pixelify, fonts.roboto)
  const em = (m: { upm: number }, x: number) => x / m.upm
  test('Pixelify Sans sets text at the standard face average width', () => {
    const scaled = em(fonts.pixelify, fonts.pixelify.avgWidth) * o.sizeAdjust
    expect(Math.abs(scaled / em(fonts.roboto, fonts.roboto.avgWidth) - 1)).toBeLessThan(0.001)
  })
  test('and in its line box', () => {
    const box = (o.ascentOverride + o.descentOverride + o.lineGapOverride) * o.sizeAdjust
    const want =
      (fonts.roboto.ascent - fonts.roboto.descent + fonts.roboto.lineGap) / fonts.roboto.upm
    expect(Math.abs(box / want - 1)).toBeLessThan(0.001)
    expect(
      Math.abs(o.ascentOverride * o.sizeAdjust - fonts.roboto.ascent / fonts.roboto.upm)
    ).toBeLessThan(5e-5)
  })
  test('the values the style sheet uses', () => {
    expect(fontFaceCss('Pixelify Sans', '/fonts/pixelify-sans.woff2', o)).toBe(
      "@font-face { font-family: 'Pixelify Sans'; src: url(/fonts/pixelify-sans.woff2) format('woff2'); font-display: swap; size-adjust: 87.87%; ascent-override: 105.57%; descent-override: 27.78%; line-gap-override: 0.00%; }"
    )
  })
  test('forced colors use an inset outline, never a border', () => {
    expect(FORCED_COLORS_BEVEL).toContain('outline-offset: -1px')
    expect(FORCED_COLORS_BEVEL).not.toContain('border')
  })
})
