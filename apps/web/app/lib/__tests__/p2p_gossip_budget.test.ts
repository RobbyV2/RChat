import { describe, expect, test } from 'bun:test'
import { rankCandidates, type Candidate } from '../p2p/gossip'
import { LOCAL } from '../p2p/limits'
import { budgetFor, victimFor, type Held } from '../p2p/node'

// The session budget grows with the server rooms joined, so a member of many servers keeps its
// links in each; and members seen up for long are linked first.

const HOUR = 60 * 60_000

// Sessions with fellow members of `rooms` servers, `per` a server, let in one by one: how many
// stay.
const kept = (budget: { sessions: number; memberSessions: number }, rooms: number, per: number) => {
  const held: (Held & { room: number })[] = []
  for (let r = 0; r < rooms; r++)
    for (let k = 0; k < per; k++) {
      const i = victimFor(held, { contact: false, kept: false }, budget)
      if (i === null) continue
      if (i >= 0) held.splice(i, 1)
      held.push({ contact: false, kept: false, lastUseful: r * per + k, room: r })
    }
  return Array.from({ length: rooms }, (_, r) => held.filter(h => h.room === r).length)
}

describe('session budget', () => {
  test('grows with the rooms joined, within its maximum', () => {
    const l = LOCAL.node
    expect(budgetFor(l, 0)).toEqual({ sessions: l.sessions, memberSessions: l.memberSessions })
    expect(budgetFor(l, 1)).toEqual({ sessions: l.sessions, memberSessions: l.memberSessions })
    expect(budgetFor(l, 10).memberSessions).toBe(10 * l.memberSessionsPerRoom)
    expect(budgetFor(l, 10).sessions).toBe(
      l.sessions + 10 * l.memberSessionsPerRoom - l.memberSessions
    )
    expect(budgetFor(l, 1000).memberSessions).toBe(l.memberSessionsMax)
  })

  test('a member of 10 servers with disjoint members keeps outTarget links in each', () => {
    const out = LOCAL.gossip.outTarget
    const before = kept(
      { sessions: LOCAL.node.sessions, memberSessions: LOCAL.node.memberSessions },
      10,
      out
    )
    const after = kept(budgetFor(LOCAL.node, 10), 10, out)
    expect(Math.min(...before)).toBeLessThan(out)
    expect(after).toEqual(Array(10).fill(out))
  })
})

describe('long-lived peers first', () => {
  test('ranking returns the matching session when two entries have the same identity', () => {
    const first = { ik: 'peer', shared: 0, moderator: false, live: false }
    const second = { ...first, live: true }
    expect(rankCandidates([first, second], 'room')).toEqual([second, first])
  })

  test('members seen up for hours lead the order far more often than by chance', () => {
    const list: Candidate[] = Array.from({ length: 30 }, (_, i) => ({
      ik: `m${i}`,
      shared: 0,
      moderator: false,
      live: false,
      up: i < 5 ? 4 * HOUR : 0,
    }))
    let lead = 0
    let flat = 0
    const runs = 500
    for (let k = 0; k < runs; k++) {
      const top = rankCandidates(list, `salt${k}`).slice(0, 4)
      lead += top.filter(c => Number(c.ik.slice(1)) < 5).length
      const even = rankCandidates(
        list.map(c => ({ ...c, up: 0 })),
        `salt${k}`
      ).slice(0, 4)
      flat += even.filter(c => Number(c.ik.slice(1)) < 5).length
    }
    // By chance, 4 x 5 / 30 = 0.67 of the first four.
    expect(flat / runs).toBeLessThan(1)
    expect(lead / runs).toBeGreaterThan(2)
  })
})
