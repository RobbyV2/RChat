import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { FxLayer } from '../../components/fx/fx_layer'
import { AccentLine, SeasonGlyph } from '../../components/fx/season_glyph'
import { activeSeasons } from '../fx/seasons'
import { dayNum } from '../fx/astro'
import { emptyAccent } from '../fx/moments'

test('a layer is an inert sibling, has no canvas on the server and retains empty state text', () => {
  const html = renderToStaticMarkup(
    <FxLayer area="no_view" place={null} empty>
      <p>Select a conversation</p>
      <SeasonGlyph />
    </FxLayer>
  )
  expect(html).toContain('data-fx-area="no_view"')
  expect(html).toContain('Select a conversation')
  expect(html.indexOf('data-fx-layer')).toBeGreaterThan(html.indexOf('</p>'))
  expect(html).toContain('pointer-events-none')
  expect(html).toContain('role="presentation"')
  expect(html).toContain('aria-hidden="true"')
  expect(html).not.toContain('<canvas')
  expect(html).not.toContain('<button')
})

test('only a playable accent adds a tab stop and the celebration is named', () => {
  const accent = emptyAccent({
    active: activeSeasons(dayNum(2026, 10, 31), 'north'),
    now: new Date(2026, 9, 31, 12),
    seasonsOn: true,
    momentsOn: true,
  })!
  const button = renderToStaticMarkup(<AccentLine accent={accent} replay={() => {}} />)
  expect(button).toContain('aria-label="Play the Halloween rain"')
  expect(button).toContain('Spooky quiet in here.')
  expect(button).not.toContain('aria-live')
  const still = renderToStaticMarkup(<AccentLine accent={accent} />)
  expect(still).toContain('🎃')
  expect(still).not.toContain('<button')
})
