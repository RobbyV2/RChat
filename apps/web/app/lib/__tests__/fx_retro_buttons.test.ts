import { describe, expect, test } from 'bun:test'
import {
  SECURITY_EMBLEMS,
  SECURITY_WORDS,
  VGA,
  retroButtonLabel,
  profileRetroButtons,
  serverRetroButtons,
  type RetroButton,
} from '../fx/retro_buttons'
import { contrast } from '../fx/vintage_tokens'

const day = 86_400
const created = Date.UTC(2024, 10, 9) / 1000
const at = (y: number, m: number, d: number, h = 12) => Date.UTC(y, m - 1, d, h) / 1000

const every = (): RetroButton[] => [
  ...profileRetroButtons({
    createdAt: created,
    now: at(2026, 11, 9),
    member: { joinedAt: created + day },
    friend: true,
    contact: true,
  }),
  ...serverRetroButtons({ createdAt: created, now: at(2026, 11, 9), members: 12_345 }),
]

describe('derived web buttons', () => {
  test('the account, server and membership each show their own month and year', () => {
    const now = at(2026, 6, 1)
    const joinedAt = at(2025, 9, 7)
    const [since, member] = profileRetroButtons({ createdAt: created, now, member: { joinedAt } })
    const [est] = serverRetroButtons({ createdAt: at(2023, 5, 5), now, members: 10 })
    expect([since.line2, member.line2, est.line2]).toEqual(['NOV 2024', 'SEP 2025', 'MAY 2023'])
    expect([since, member, est].map(retroButtonLabel)).toEqual([
      'Since November 2024',
      'Member since September 2025',
      'Established May 2023',
    ])
  })
  test('all twelve months have compact uppercase names', () => {
    const labels = Array.from(
      { length: 12 },
      (_, i) => profileRetroButtons({ createdAt: at(2024, i + 1, 1), now: at(2026, 6, 2) })[0].line2
    )
    expect(labels).toEqual(
      'JAN FEB MAR APR MAY JUN JUL AUG SEP OCT NOV DEC'.split(' ').map(m => m + ' 2024')
    )
  })
  test('use the offset at each event, including across UTC month and year boundaries', () => {
    const made = Date.UTC(2024, 11, 31, 23, 30) / 1000
    const joinedAt = Date.UTC(2025, 2, 1, 0, 30) / 1000
    const now = at(2026, 5, 18)
    const facts = { createdAt: made, member: { joinedAt }, now }
    const offset = (s: number) => (s === made ? 60 : s === joinedAt ? -60 : 0)
    expect(profileRetroButtons(facts).map(b => b.line2)).toEqual(['DEC 2024', 'MAR 2025'])
    expect(profileRetroButtons(facts, offset).map(b => b.line2)).toEqual(['JAN 2025', 'FEB 2025'])
    const [est] = serverRetroButtons({ createdAt: made, now, members: 1 }, offset)
    expect(retroButtonLabel(est)).toBe('Established January 2025')
    const [member] = profileRetroButtons({ member: { joinedAt: made + 3600 }, now }, -60)
    expect(retroButtonLabel(member)).toBe('Member since December 2024')
  })
  test('profile: since, the anniversary cake, membership', () => {
    const ids = profileRetroButtons({
      createdAt: created,
      now: at(2026, 11, 9),
      member: { joinedAt: created + day },
    }).map(b => b.id)
    expect(ids).toEqual(['since', 'cake', 'member'])
    expect(
      profileRetroButtons({ createdAt: created, now: at(2026, 11, 10) }).map(b => b.id)
    ).toEqual(['since'])
    expect(profileRetroButtons({ createdAt: created, now: created + 3600 }).map(b => b.id)).toEqual(
      ['since']
    )
    expect(profileRetroButtons({ createdAt: created, now: at(2025, 11, 9) })[1].line1).toBe(
      '1 YEAR'
    )
  })
  test('a contact with no account here has no account buttons', () => {
    expect(profileRetroButtons({ now: at(2026, 11, 9), contact: true }).map(b => b.id)).toEqual([
      'contact',
    ])
    expect(profileRetroButtons({ createdAt: null, now: at(2026, 11, 9) })).toEqual([])
  })
  test('skip out-of-range dates without hiding other facts or the Unix epoch', () => {
    const now = at(2026, 11, 9)
    const profile = profileRetroButtons({ createdAt: 1e20, now, member: { joinedAt: 0 } })
    expect(profile.map(retroButtonLabel)).toEqual(['Member since January 1970'])
    const server = serverRetroButtons({ createdAt: Number.NaN, now, members: 5 })
    expect(server.map(b => b.id)).toEqual(['members', 'any'])
  })

  test('29 February anniversaries show on 28 February in other years', () => {
    const leap = Date.UTC(2024, 1, 29, 12) / 1000
    expect(profileRetroButtons({ createdAt: leap, now: at(2025, 2, 28) }).map(b => b.id)).toContain(
      'cake'
    )
    expect(profileRetroButtons({ createdAt: leap, now: at(2028, 2, 29) }).map(b => b.id)).toContain(
      'cake'
    )
    expect(
      profileRetroButtons({ createdAt: leap, now: at(2028, 2, 28) }).map(b => b.id)
    ).not.toContain('cake')
  })
  test("dates follow the viewer's local calendar", () => {
    const lateUtc = Date.UTC(2024, 10, 9, 23) / 1000
    expect(
      profileRetroButtons({ createdAt: lateUtc, now: at(2026, 11, 10, 2) }, 180).map(b => b.id)
    ).toContain('cake')
  })
  test('server buttons', () => {
    const b = serverRetroButtons({ createdAt: created, now: at(2026, 6, 1), members: 12_345 })
    expect(b.map(x => x.id)).toEqual(['est', 'members', 'any'])
    expect(b[1].line1).toBe('12K')
    expect(
      serverRetroButtons({ createdAt: created, now: at(2026, 6, 1), members: 1 })[1].line2
    ).toBe('MEMBER')
  })
  test('the site admin flag changes nothing', () => {
    const plain = profileRetroButtons({ createdAt: created, now: at(2026, 11, 9) })
    const admin = profileRetroButtons({
      createdAt: created,
      now: at(2026, 11, 9),
      is_site_admin: true,
    } as never)
    expect(admin).toEqual(plain)
  })
})

describe('never like a security marker', () => {
  test('no security or identity word, no security emblem', () => {
    for (const b of every()) {
      const text = `${b.line1} ${b.line2 ?? ''} ${retroButtonLabel(b)}`.toLowerCase()
      for (const w of SECURITY_WORDS)
        expect([b.id, w, new RegExp(`\\b${w}`).test(text)]).toEqual([b.id, w, false])
      expect([b.id, SECURITY_EMBLEMS.includes(b.emblem ?? '')]).toEqual([b.id, false])
    }
  })
  test('only fixed words and numbers: no user text to mask or reveal', () => {
    for (const b of every())
      for (const line of [b.line1, b.line2].filter(Boolean))
        expect([b.id, /^[A-Z0-9 .,]+$/.test(line!)]).toEqual([b.id, true])
  })
})

describe('readable', () => {
  test('every button meets 4.5:1', () => {
    for (const b of every())
      expect([b.id, contrast(VGA[b.fg], VGA[b.bg]) >= 4.5]).toEqual([b.id, true])
  })
  test('other labels read as words', () => {
    expect(retroButtonLabel({ line1: '1 YEAR', line2: 'TODAY' })).toBe('1 year today')
  })
})
