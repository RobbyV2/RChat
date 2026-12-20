import { describe, expect, test } from 'bun:test'
import { giveawayDraw, ready } from '../automation'

describe('seeded giveaway draws', () => {
  test('sorts and deduplicates entrants identically on every device', async () => {
    await ready()
    const entries = ['zoe', 'alice', 'bob', 'cora', 'dan', 'erin', 'alice']
    const first = giveawayDraw({ entries, n: 2, seed: '07'.repeat(32) })
    expect(first).toHaveLength(2)
    expect(new Set(first).size).toBe(2)
    expect(giveawayDraw({ entries: [...entries].reverse(), n: 2, seed: '07'.repeat(32) })).toEqual(
      first
    )
    expect(giveawayDraw({ entries, n: 2, seed: '08'.repeat(32) })).not.toEqual(first)
  })

  test('rerolls exclude every past winner and cap to eligible entrants', async () => {
    await ready()
    const entries = ['alice', 'bob', 'cora', 'dan']
    const first = giveawayDraw({ entries, n: 2, seed: '03'.repeat(32) })
    const again = giveawayDraw({ entries, n: 3, seed: '04'.repeat(32), past: first })
    expect(again).toHaveLength(2)
    expect(again.some(x => first.includes(x))).toBe(false)
    expect(giveawayDraw({ entries: [], n: 3, seed: '04'.repeat(32) })).toEqual([])
    expect(giveawayDraw({ entries, n: 3, seed: 'bad' })).toEqual([])
  })
})
