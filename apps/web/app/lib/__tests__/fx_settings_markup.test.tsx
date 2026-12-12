import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Birthday, Celebrations } from '../../components/fx/fx_settings'
import { dayNum } from '../fx/astro'
import { nextWindow, seasonDates, todayLine } from '../fx/calendar_text'
import { SEASONS, activeSeasons, type SeasonId } from '../fx/seasons'

const season = (id: SeasonId) => SEASONS.find(s => s.id === id)!

test('celebration windows include both year edges and the next leap day', () => {
  const jan = dayNum(2027, 1, 1)
  expect(nextWindow(season('new_year'), jan)).toEqual({ first: jan - 1, last: jan })
  const leap = dayNum(2028, 2, 29)
  expect(nextWindow(season('leap_day'), dayNum(2024, 3, 1))).toEqual({ first: leap, last: leap })
  expect(seasonDates(season('leap_day'), jan, 'en-GB')).toBe('29 February 2028')
  const day = dayNum(2026, 10, 31)
  expect(
    todayLine({
      day,
      active: activeSeasons(day, 'north'),
      hemisphere: 'north',
      excluded: new Set(),
    })
  ).toContain('Halloween')
  expect(seasonDates(season('halloween'), day)).toContain('On now')
})

test('an account setting can never override the instance allow-list', () => {
  const html = renderToStaticMarkup(
    <Celebrations
      day={dayNum(2026, 10, 31)}
      allow={['halloween', 'christmas']}
      off={['christmas']}
      change={() => {}}
    />
  )
  expect(html.match(/role="switch"/g)).toHaveLength(SEASONS.length)
  expect(html.match(/aria-checked="true"/g)).toHaveLength(1)
  expect(html.match(/disabled=""/g)).toHaveLength(SEASONS.length - 2)
  expect(html).toContain('Turned off on this site')
  expect(html).toContain('On now')
})

test('month and day allow February 29 without collecting a year', () => {
  const html = renderToStaticMarkup(<Birthday value="02-29" change={() => {}} />)
  expect(html.match(/<select/g)).toHaveLength(2)
  expect(html.match(/<option/g)).toHaveLength(12 + 29 + 2)
  expect(html).toContain('Clear birthday')
  expect(html).not.toContain('year')
  expect(html).not.toContain('2000')
})
