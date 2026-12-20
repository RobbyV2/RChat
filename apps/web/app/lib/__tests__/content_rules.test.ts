import { describe, expect, test } from 'bun:test'
import cases from '../../../../../assets/content_cases.json'
import { previewUrls, spoileredUrls } from '../embed_links'
import { groupKindsFor } from '../group_pings'
import { readPollView } from '../p2p/polls'
import { groupRows, type PeerGroups } from '../p2p/group_mentions'
import { maskCode, mentionCandidates } from '../mentions'
import { TIMERS } from '../message_timer'
import { runoffRows } from '../polls'
import { uploadLifetime } from '../upload_expiry'
import { OUTGOING_EVENTS } from '../webhooks'
import { decode } from '../api/gen'
import { jsBuild, wasmBuild } from './helpers/perms'

for (const [name, build] of [
  ['wasm', wasmBuild],
  ['js', jsBuild],
] as const) {
  describe(`hosted content rules in ${name}`, () => {
    test('the picker, channel and role timers use the same durations', async () => {
      const rules = await build()
      expect([...rules.content_timers()]).toEqual([...TIMERS])
      for (const n of TIMERS) expect(rules.content_timer(n)).toBe(true)
      for (const n of [0, 300.5, 301, Infinity, NaN]) expect(rules.content_timer(n)).toBe(false)
      expect(rules.content_post_timer(86400, Float64Array.of(7, 3600, 604800))).toBe(3600)
      expect(rules.content_post_timer(300, Float64Array.of(0, 3600))).toBe(300)
      expect(rules.content_post_timer(0, Float64Array.of(0, 3.5))).toBe(0)
      expect(rules.content_expiry(400, 300, 100)).toBe(400)
    })

    test('candidate names and code boundaries', async () => {
      const rules = await build()
      for (const { text, masked, candidates } of cases.mentions) {
        expect(rules.content_mask_code(text)).toBe(masked)
        expect(JSON.parse(rules.content_mention_candidates(text))).toEqual(candidates)
        expect(maskCode(text)).toBe(masked)
        expect(mentionCandidates(text)).toEqual(candidates)
      }
    })

    test('the same authorized groups and current recipients in encrypted and hosted rows', async () => {
      const rules = await build()
      for (const c of cases.groups.cases) {
        const groups = JSON.parse(
          rules.content_group_select(
            c.text,
            c.mass,
            c.any_role,
            JSON.stringify(cases.groups.roles),
            c.max
          )
        ) as PeerGroups
        expect(groups).toEqual(c.groups)
        expect(
          JSON.parse(
            rules.content_group_addresses(JSON.stringify(groups), c.online, JSON.stringify(c.mine))
          )
        ).toEqual(c.addresses)
        expect(c.addresses).toEqual(
          groupKindsFor(
            {
              group_mentions: groupRows(groups),
              author: { username: 'author' },
              channel_id: 'c',
              thread_root_id: null,
            },
            { username: 'member', member: true, online: c.online, roleIds: c.mine }
          )
        )
      }
    })

    test('scrubbed and spoilered URLs', async () => {
      const rules = await build()
      for (const { text, shown, hidden } of cases.links) {
        expect(JSON.parse(rules.content_preview_links(text, 3))).toEqual({ shown, hidden })
        expect(previewUrls(text)).toEqual(shown)
        expect(spoileredUrls(text)).toEqual(hidden)
      }
    })

    test('the configured file lifetime', async () => {
      const rules = await build()
      for (const { choice, stored, cap_days, lifetime } of cases.expiry) {
        expect(rules.content_upload_lifetime(stored ?? undefined, cap_days) ?? null).toBe(lifetime)
        const read = decode.UploadExpiry.parse(choice)
        if (!read.ok) throw new Error('Unknown expiry choice')
        expect(uploadLifetime(read.value, cap_days, 86400)).toBe(lifetime)
      }
    })

    test('peer events and encrypted annotations agree on the same ballot', async () => {
      const rules = await build()
      const def = {
        kind: 'single',
        options: [
          { id: 'one', text: 'First' },
          { id: 'two', text: 'Second' },
        ],
        anonymous: false,
        results: 'after_vote',
        allow_change: true,
        allow_add: false,
        min: 1,
        max: 1,
      }
      const common = { question: 'Which?', def, me: 'B' }
      const choices = [{ option: 'two', value: 1 }]
      const peer = readPollView(
        rules.content_poll_peer(
          JSON.stringify({
            ...common,
            id: 'poll',
            sender: 'A',
            server: false,
            sent: 0,
            now: 20,
            events: [
              { id: 'vote', sender: 'B', type: 'ballot', ts: 10, c: { target: 'poll', choices } },
            ],
          })
        )
      )
      const sealed = readPollView(
        rules.content_poll_sealed(
          JSON.stringify({
            ...common,
            sentMs: 0,
            nowMs: 20,
            closedBy: null,
            votes: [{ id: 1, who: 'B', at: 10, choices }],
          })
        )
      )
      expect(peer?.poll.mine).toEqual([2])
      expect(sealed).toEqual(peer)
    })

    test('inbox suppression and muted counters work with either rules build', async () => {
      const rules = await build()
      expect(rules.notify_inbox(2, 'role', false, true)).toBe(false)
      expect(rules.notify_inbox(2, 'everyone,role', false, true)).toBe(true)
      expect(rules.notify_inbox(2, '', false, false)).toBe(false)
      expect(rules.notify_inbox(3, undefined, false, false)).toBe(false)
      // A muted channel badges its listable pings but has no unread dot.
      expect([...rules.notify_totals(Float64Array.of(6, 7, 3, 1, 1))]).toEqual([3, 0, 0])
    })

    test('the rounds and winner shown on a ranked poll', async () => {
      const rules = await build()
      for (const { options, ballots, rounds, winner } of cases.polls) {
        expect(
          JSON.parse(rules.content_poll_runoff(JSON.stringify(options), JSON.stringify(ballots)))
        ).toEqual([rounds, winner])
        const poll = decode.Poll.parse({
          kind: 'ranked',
          question: 'Best?',
          options: options.map(id => ({ id, text: String(id), emoji: null })),
          anonymous: false,
          show_results: 'always',
          allow_change: true,
          allow_add: false,
          min_choices: 1,
          max_choices: options.length,
          scale: null,
          closes_at: null,
          closed: false,
          voters: ballots.length,
          results: { counts: rounds[0].counts, rounds, winner, distribution: [], average: null },
          mine: null,
        })
        if (!poll.ok) throw new Error('Invalid ranked poll')
        expect(
          runoffRows(poll.value).map(row => ({
            counts: row.rows.map(({ option, count }) => ({ option_id: option?.id, count })),
            eliminated: row.eliminated,
            exhausted: row.exhausted,
          }))
        ).toEqual(rounds)
      }
      expect(JSON.parse(rules.content_poll_runoff('null', '[]'))).toBeNull()
    })

    test('outgoing webhook subscriptions', async () => {
      const rules = await build()
      expect(JSON.parse(rules.content_hook_events())).toEqual(OUTGOING_EVENTS.map(e => e.key))
    })
  })
}
