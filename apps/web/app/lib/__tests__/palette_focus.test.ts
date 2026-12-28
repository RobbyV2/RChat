import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { showInPalette } from '../../components/palette_focus'

const pane = (top: number, height: number, scrollHeight: number, scale = 1) =>
  ({
    scrollTop: 0,
    scrollHeight,
    clientHeight: height,
    getBoundingClientRect: () => ({ top, height: height * scale }),
  }) as HTMLElement

const row = (top: number) =>
  ({ offsetHeight: 44, getBoundingClientRect: () => ({ top }) }) as HTMLElement

test('opening and receiving results never scroll a shared pane away from the editor', () => {
  const body = pane(720, 200, 700)
  const list = Object.assign(pane(890, 530, 530), { parentElement: body })
  const option = row(934)
  showInPalette(list, option)
  expect(body.scrollTop).toBe(0)
  expect(list.scrollTop).toBe(0)
  showInPalette(list, option, true)
  expect(body.scrollTop).toBe(58)
  expect(list.scrollTop).toBe(0)
})

test('desktop results scroll inside the list even while the palette is scaling', () => {
  const body = pane(40, 400, 700)
  const list = Object.assign(pane(200, 200, 530, 0.98), { parentElement: body })
  showInPalette(list, row(200 + 220 * 0.98), true)
  expect(list.scrollTop).toBeCloseTo(64)
  showInPalette(list, row(200 - 30 * 0.98))
  expect(list.scrollTop).toBeCloseTo(34)
  expect(body.scrollTop).toBe(0)
})

test('a wrapped option taller than the result pane keeps its title in view', () => {
  const list = pane(200, 32, 240)
  showInPalette(list, row(258))
  expect(list.scrollTop).toBe(58)
})

test('the mobile palette gives up height at the bottom as the keyboard opens', () => {
  const css = readFileSync(new URL('../../globals.css', import.meta.url), 'utf8')
  const rule = css.match(/\[data-palette\]\[data-sheet\]\s*\{([^}]+)\}/)?.[1] ?? ''
  expect(rule).toContain('height: auto')
  const top = rule.match(/top: min\((\d+)%, var\((--space-\w+)\), (\d+)px\)/)
  const rem = Number(css.match(new RegExp(`${top?.[2]}: ([\\d.]+)rem`))?.[1])
  for (const zoom of [8, 16, 32]) {
    const gap = (height: number) =>
      Math.min((height * Number(top?.[1])) / 100, zoom * rem, Number(top?.[3]))
    expect(gap(844)).toBeGreaterThan(0)
    expect(gap(844)).toBe(gap(360))
    expect(gap(200)).toBeLessThanOrEqual(30)
  }
})
