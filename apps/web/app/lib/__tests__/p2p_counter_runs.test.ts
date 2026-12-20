import { describe, expect, test } from 'bun:test'
import { counterHistory, detectors, levelOf } from '../automation'
import { automationJs, automationWasm, loadAutomation } from './helpers/automation'

const docs = [
  {
    id: 'xp',
    body: {
      name: 'Points',
      trigger: { type: 'message_sent' },
      conditions: [{ type: 'cooldown', per: 'member', seconds: 60 }],
      actions: [
        { aid: 'a', type: 'counter_add', name: 'xp', amount: { random: { min: 15, max: 25 } } },
      ],
    },
  },
]
const fact = (key: string, at: number) => ({
  key,
  event: { kind: 'message_sent', at, member: { name: 'alice' } },
})

for (const build of [automationWasm, automationJs]) {
  describe('reader-local counter history ' + build.name, () => {
    test('only admitted source events award points and the same events always give the same counts', async () => {
      await loadAutomation(build)
      const first = counterHistory(docs, 5)
      const second = counterHistory(docs, 5)
      try {
        const forged = {
          key: 'forged',
          event: { kind: 'counter_reached', at: 13, counter: 'xp', counter_value: 999 },
        }
        const all = first.derive(
          [fact('b', 2), fact('a', 1), fact('c', 61), forged, fact('c', 61)],
          ['c'],
          100
        )
        const cold = second.derive([fact('a', 1), fact('c', 61)], [], 100)
        expect(all.values).toEqual(cold.values)
        expect(all.values[0]?.value).toBeGreaterThanOrEqual(30)
        expect(all.values[0]?.value).toBeLessThanOrEqual(50)
        expect(all.changes).toHaveLength(1)
        expect(all.changes[0]?.event.cause).toEqual(['xp'])
        expect(all.changes[0]?.event.counter_before).toBe(all.before['c']?.[0]?.value)
        expect(cold.changes).toEqual([])
        expect(first.derive([fact('c', 61)], ['c'], 100).changes).toEqual([])
      } finally {
        first.free()
        second.free()
      }
    })
    test('a runner sees a crossing once, including a jump over an XP level', async () => {
      await loadAutomation(build)
      const d = detectors()
      const fired = (before: number, after: number) =>
        d.fires('room', {
          id: 'reward',
          rules: 5,
          body: {
            name: 'Reward',
            trigger: { type: 'counter_reached', counter: 'xp', value: 100, levels: true },
            conditions: [{ type: 'counter', name: 'xp', at_least: 100 }],
            actions: [{ aid: 'a', type: 'add_role', role: 'level' }],
          },
          event: {
            kind: 'counter_reached',
            at: 2,
            member: { name: 'alice' },
            counter: 'xp',
            counter_before: before,
            counter_value: after,
            cause: ['award'],
          },
          counters: [{ name: 'xp', target: 'alice', value: after }],
          draws: [],
          local: null,
        }).fires
      expect(fired(98, 115)).toBe(true)
      expect(fired(115, 130)).toBe(false)
      expect(fired(250, 269)).toBe(true)
      expect(levelOf(269)).toBe(2)
    })
  })
}
