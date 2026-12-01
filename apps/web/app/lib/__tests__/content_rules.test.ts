import { describe, expect, test } from 'bun:test'
import cases from '../../../../../assets/content_cases.json'
import { previewUrls, spoileredUrls } from '../embed_links'
import { maskCode, mentionCandidates } from '../mentions'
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
    test('candidate names and code boundaries', async () => {
      const rules = await build()
      for (const { text, masked, candidates } of cases.mentions) {
        expect(rules.content_mask_code(text)).toBe(masked)
        expect(JSON.parse(rules.content_mention_candidates(text))).toEqual(candidates)
        expect(maskCode(text)).toBe(masked)
        expect(mentionCandidates(text)).toEqual(candidates)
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
