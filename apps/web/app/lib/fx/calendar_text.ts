import { fromDayNum } from './astro'
import { nextSeason, type Season } from './seasons'
import type { Today } from './program'

const civil = (day: number) => new Date(day * 86_400_000)

const dayLabel = (day: number, year: boolean, locale?: string) =>
  civil(day).toLocaleDateString(locale, {
    timeZone: 'UTC',
    day: 'numeric',
    month: 'long',
    ...(year ? { year: 'numeric' } : {}),
  })

// Dates in the table are already local civil days, even west of UTC.
export function nextWindow(season: Season, day: number) {
  const { y } = fromDayNum(day)
  let best: { first: number; last: number } | null = null
  for (const year of [y - 1, y, y + 1, y + 2, y + 3, y + 4])
    for (const [first, last] of season.windows(year))
      if (last >= day && (!best || first < best.first)) best = { first, last }
  return best
}

export function seasonDates(season: Season, day: number, locale?: string) {
  const when = nextWindow(season, day)
  if (!when) return 'No upcoming dates'
  const { first, last } = when
  const lead = first <= day ? 'On now · ' : ''
  if (first === last) return lead + dayLabel(first, true, locale)
  const format = new Intl.DateTimeFormat(locale, {
    timeZone: 'UTC',
    day: 'numeric',
    month: 'long',
    year: 'numeric',
  })
  const start = civil(first)
  const end = civil(last)
  return (
    lead +
    (typeof format.formatRange === 'function'
      ? format.formatRange(start, end)
      : `${format.format(start)} – ${format.format(end)}`)
  )
}

export function todayLine(today: Today, locale?: string) {
  const names = today.active.map(a => a.season.label)
  if (names.length) return `Today is ${new Intl.ListFormat(locale).format(names)}.`
  const next = nextSeason(today.day, today.hemisphere, new Set(today.excluded))
  if (!next) return 'No celebrations are coming up.'
  return `Next up is ${next.season.label} on ${dayLabel(next.first, false, locale)}.`
}
