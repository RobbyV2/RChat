import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { CounterLookup, Standings } from '../../components/leaderboard'
import { decode, type Leaderboard } from '../api/gen'
import { rankMembers } from '../automation'
import { personCalled } from '../names'
import type { LeaderboardAt } from '../place/leaderboard'
import { constant } from '../place/live'
import { jsonOr } from '../schema'
import { automationJs, automationWasm, loadAutomation } from './helpers/automation'

const board: Leaderboard = {
  counter: 'xp',
  counters: ['xp', 'rep'],
  hidden: true,
  me: { username: 'eve', value: 2310, rank: 14, level: 7 },
  entries: [{ username: 'alice', value: 23400, level: 17, rank: 1 }],
  next: 'xp:50',
}
const noop = () => {}
const at: LeaderboardAt = {
  name: who => personCalled(who, who),
  server: 'Book Club',
  local: true,
  manages: constant(true),
  member: name => name,
  read: async () => board,
  hide: async () => {},
  counters: async () => [],
  close: noop,
}
describe('Leaderboard', () => {
  test('the hidden viewer has a private rank, a switch, the next page and a local-history explanation', () => {
    const markup = renderToStaticMarkup(
      <Standings page={board} at={at} busy={false} read={noop} hide={noop} />
    )
    for (const line of [
      'Book Club',
      'From messages this device has',
      'You · #14',
      'Level 7',
      'Only you see this rank',
      'Hide me',
      'alice',
      'Load more',
    ])
      expect(markup).toContain(line)
    expect(markup).not.toContain('eve</')
    const manager = renderToStaticMarkup(<CounterLookup at={at} />)
    expect(manager).toContain('Member counters')
    expect(manager).toContain('View')
  })
  test('a hosted member can hide before earning a point', () => {
    const markup = renderToStaticMarkup(
      <Standings
        page={{ ...board, entries: [], me: null, hidden: false, next: null }}
        at={{ ...at, local: false }}
        busy={false}
        read={noop}
        hide={noop}
      />
    )
    expect(markup).toContain('No public scores yet')
    expect(markup).toContain('Hide me')
    expect(markup).not.toContain('From messages')
    expect(markup).not.toContain('Load more')
  })
  for (const build of [automationWasm, automationJs]) {
    test(
      build.name + ' ranks only admitted visible members, with the same shape as hosted pages',
      async () => {
        await loadAutomation(build)
        const admitted = Array.from({ length: 55 }, (_, n) => 'user' + String(n).padStart(2, '0'))
        const values = [...admitted, 'pending'].map(target => ({ name: 'xp', target, value: 255 }))
        values.push({ name: 'strikes', target: 'user02', value: 5 })
        const read = (counter = 'xp', cursor: string | null = null) =>
          jsonOr(
            rankMembers({
              counter,
              cursor,
              values,
              admitted,
              hidden: ['user01', 'user53'],
              me: 'user53',
            }),
            decode.Leaderboard,
            null
          )
        const first = read()
        expect(first?.counters).toEqual(['xp'])
        expect(first?.entries).toHaveLength(50)
        expect(first?.entries[1]).toMatchObject({ username: 'user02', rank: 2, level: 2 })
        expect(first?.me?.rank).toBe(53)
        expect(first?.hidden).toBe(true)
        expect(read('xp', first?.next)?.entries.map(x => x.username)).toEqual([
          'user51',
          'user52',
          'user54',
        ])
        expect(read('strikes')).toBeNull()
        expect(read('xp', 'wrong:50')).toBeNull()
      }
    )
  }
})
