import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { layoutIssues, type LayoutNode } from '../layout_check'
import { buttonLook, sideRowButtonLook, tabLook } from '../controls'

const css = readFileSync(new URL('../../globals.css', import.meta.url), 'utf8').replace(/\s+/g, ' ')
const sizes = (pattern: RegExp) => {
  const hit = pattern.exec(css)
  if (!hit) throw new Error(`Missing sizing rule ${pattern}`)
  return hit.slice(1).map(Number)
}
const [small] = sizes(/--space-sm: ([\d.]+)rem/)
const [large] = sizes(/--space-lg: ([\d.]+)rem/)

// Model the floating boxes in their overlay, whose height already excludes the keyboard.
const floating = (
  label: string,
  width: number,
  height: number,
  left: number,
  top: number
): LayoutNode => ({
  label,
  id: 1,
  parent: null,
  box: { left, top, right: left + width, bottom: top + height },
  flow: false,
  content: true,
  inline: false,
  ellipsis: false,
  clipX: false,
  clipY: false,
  scrollX: false,
  scrollY: false,
})

test('centered sheets and both palette heights stay clear of cutouts and the home indicator', () => {
  const [gutter] = sizes(
    /--app-float-edge: max\(\s*min\(var\(--space-lg\), (\d+)px\), env\(safe-area-inset-left, 0px\), env\(safe-area-inset-right, 0px\)/
  )
  const [wide] = sizes(
    /@utility w-dialog-wide \{ width: min\((\d+)rem, calc\(100% - 2 \* var\(--app-float-edge\)\)/
  )
  const [sheet] = sizes(
    /@utility max-h-float-sheet \{ max-height: min\((\d+)%, calc\(100% - 2 \* max\(var\(--space-sm\), env\(safe-area-inset-bottom/
  )
  const [palette] = sizes(
    /@utility w-palette \{ width: min\((\d+)rem, calc\(100% - 2 \* var\(--app-float-edge\)\)/
  )
  const [top] = sizes(/@utility top-palette \{ top: (\d+)%/)
  const heights = [
    sizes(
      /@utility h-palette \{ height: min\((\d+)rem, calc\((\d+)% - env\(safe-area-inset-bottom/
    ),
    sizes(
      /@utility max-h-palette \{ max-height: min\((\d+)rem, calc\((\d+)% - env\(safe-area-inset-bottom/
    ),
  ]
  expect(wide).toBeGreaterThan(28)
  for (const width of [320, 360, 768, 1280]) {
    const safe = { top: 0, left: width >= 768 ? 44 : 0, right: 0, bottom: 34 }
    for (const rem of [8, 16, 32]) {
      const room = width - 2 * Math.max(Math.min(rem * large, gutter), safe.left, safe.right)
      for (const height of [240, 800]) {
        const frame = { width, height, safe }
        const w = Math.min(wide * rem, room)
        const h = Math.min((height * sheet) / 100, height - 2 * Math.max(rem * small, safe.bottom))
        expect(
          layoutIssues([floating('sheet', w, h, (width - w) / 2, (height - h) / 2)], frame)
        ).toEqual([])
        if (width < 768) continue // On phones the palette is a bottom sheet.
        for (const [max, fraction] of heights) {
          const pw = Math.min(palette * rem, room)
          const ph = Math.min(max * rem, (height * fraction) / 100 - safe.bottom)
          const panel = floating('palette', pw, ph, (width - pw) / 2, (height * top) / 100)
          expect(layoutIssues([panel], frame)).toEqual([])
          expect(ph).toBeGreaterThanOrEqual(3 * 44)
        }
      }
    }
  }
})

test('the image viewer leaves room for a filename alongside four phone actions', () => {
  const [floor, preferred, cap] = sizes(/--app-touch-size: clamp\((\d+)px, ([\d.]+)rem, (\d+)vw\)/)
  const [gap] = sizes(
    /\[data-media-lightbox\] > \.h-14 \{[^}]*gap: min\(var\(--space-sm\), (\d+)px\)/
  )
  for (const width of [320, 360]) {
    for (const rem of [8, 16, 32]) {
      const side = rem * small
      const target = Math.max(floor, Math.min(preferred * rem, (width * cap) / 100))
      expect(target).toBeGreaterThanOrEqual(44)
      expect(width - 2 * side - 4 * (target + Math.min(side, gap))).toBeGreaterThanOrEqual(2 * rem)
    }
  }
})

test('selected navigation uses one theme pair without repainting custom themes or primary buttons', () => {
  expect(tabLook).toContain('app-control')
  expect(sideRowButtonLook('plain')).toContain('app-control')
  expect(buttonLook('tonal', 'md')).toContain('vt-button bg-secondary-container')
  expect(buttonLook('filled', 'md')).not.toContain('bg-secondary-container')
  const active = css.match(
    /:root:not\(\[data-style='vintage'\], \[data-rchat-custom-theme\]\) \.app-control[^}]+/
  )?.[0]
  for (const token of [
    "[data-motion='nav.indicator']",
    '.vt-button.bg-secondary-container',
    "[aria-selected='true']",
    "[aria-current='page']",
    'background-color: var(--color-primary-container)',
    'color: var(--color-on-primary-container)',
  ])
    expect(active).toContain(token)
})

test('keyboard actions stay visible in chat, palette and viewer scroll regions', () => {
  expect(css).toContain(
    '[data-row-focus] [data-toolbar]:focus-within { opacity: 1; pointer-events: auto; transition: none;'
  )
  expect(css).toContain('[data-composer-box]:has(textarea[data-composer]:focus-visible)')
  expect(css).toContain('[data-palette-editor]:has([data-palette-input]:focus-visible)')
  const forced = css.slice(css.indexOf('@media (forced-colors: active)'))
  expect(forced).toMatch(/\[data-composer-box\]:has\([^{}]+\{ outline: 2px solid Highlight;/)
  expect(forced).toMatch(/\[data-palette-input\]:focus-visible,[^}]+outline-offset: -2px;/)
  expect(css).toContain(
    ':has([data-palette-input]) > .overflow-y-auto { flex: none; overflow: visible;'
  )
  expect(css).toContain('.overflow-x-auto) .app-control:focus-visible { outline-offset: -2px;')
})
