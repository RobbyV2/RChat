import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RetroButtonWall, wallCapacity } from '../../components/fx/retro_button_wall'
import { profileRetroButtons } from '../fx/retro_buttons'

const createdAt = new Date(2024, 4, 20, 12).getTime() / 1000
const now = new Date(2026, 4, 20, 12).getTime() / 1000

test('a profile wall is text pictures in a separate labelled list, never actions', () => {
  const html = renderToStaticMarkup(
    <RetroButtonWall
      kind="profile"
      profile={{ createdAt, now, friend: true, member: { joinedAt: createdAt } }}
      vintage={false}
      moments
    />
  )
  expect(html).toContain('Web buttons')
  expect(html).toContain('aria-label="Since May 2024"')
  expect(html).toContain('aria-label="Member since May 2024"')
  expect(html).toContain('<span>MEMBER</span><span>MAY 2024</span>')
  expect(html).toContain('aria-label="2 years today"')
  expect(html).toContain('aria-label="Friend"')
  expect(html.match(/role="listitem"/g)).toHaveLength(4)
  expect(html.match(/role="img"/g)).toHaveLength(4)
  expect(html).not.toMatch(/<(button|svg|img|canvas)\b/)
})

test('the server wall keeps historical facts with moments off', () => {
  const html = renderToStaticMarkup(
    <RetroButtonWall
      kind="server"
      server={{ createdAt, now, members: 12_342 }}
      vintage
      moments={false}
    />
  )
  expect(html).toContain('aria-label="Established May 2024"')
  expect(html).toContain('<span>EST.</span><span>MAY 2024</span>')
  expect(html).toContain('aria-label="12k members"')
  expect(html).not.toContain('BIRTHDAY')
  expect(html).toContain('ANYWHERE')
})

test('the wall measures two lines on phones and grows with text, including in narrow panes', () => {
  expect(wallCapacity(280, 4, 88)).toBe(6)
  expect(wallCapacity(280, 4, 126)).toBe(4)
  expect(wallCapacity(280, 4, 141)).toBe(2)
  expect(wallCapacity(640, 4, 100)).toBe(Infinity)
})

test('each date uses its own historical offset', () => {
  const made = Date.UTC(2024, 4, 20, 23, 30) / 1000
  const today = Date.UTC(2026, 4, 20, 23, 30) / 1000
  const buttons = profileRetroButtons({ createdAt: made, now: today }, t => (t === made ? 60 : 0))
  expect(buttons.map(b => b.id)).toEqual(['since'])
})
