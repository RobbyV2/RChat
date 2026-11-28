import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { BEFORE_SWITCHES, FEATURE_KEYS, FEATURES } from '../features/registry.gen'
import { featureStates, type FeatureChoices, type FeatureState } from '../features/state'
import { siteSettings } from '../features'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'

interface Case {
  name: string
  site: FeatureChoices
  server: FeatureChoices | null
  channel: FeatureChoices | null
  text_only?: boolean
  want: Record<string, string>
}

const CASES = JSON.parse(
  readFileSync(
    join(
      fileURLToPath(new URL('.', import.meta.url)),
      '..',
      '..',
      '..',
      '..',
      '..',
      'assets',
      'feature_cases.json'
    ),
    'utf8'
  )
) as Case[]

const written = (s: FeatureState) => (s.on ? 'on' : `off ${s.at} ${s.why}`)

for (const [name, build] of [
  ['wasm', wasmBuild],
  ['js', jsBuild],
] as const) {
  describe(`feature rules (${name})`, () => {
    test('the feature cases hold', async () => {
      await loadPerms(build)
      expect(CASES.length).toBeGreaterThanOrEqual(6)
      for (const c of CASES) {
        const states = featureStates({
          site: c.site,
          server: c.server,
          channel: c.channel,
          textOnly: c.text_only ?? false,
        })
        for (const [key, want] of Object.entries(c.want)) {
          const got = states[key as keyof typeof states]
          expect([c.name, key, got ? written(got) : 'missing']).toEqual([c.name, key, want])
        }
      }
    })

    test('a child off by its parent names the parent', async () => {
      await loadPerms(build)
      const states = featureStates({
        site: { guests_enabled: false, guest_chat_enabled: true },
        server: null,
        channel: null,
        textOnly: false,
      })
      expect(states.guest_chat_enabled).toEqual({
        on: false,
        at: 'site',
        why: 'parent',
        parent: 'guests_enabled',
      })
    })
  })
}

describe('feature registry', () => {
  test('lists every key once, in the order of the shared rules', () => {
    expect(FEATURES.map(f => f.key)).toEqual([...FEATURE_KEYS])
    expect(new Set(FEATURE_KEYS).size).toBe(FEATURE_KEYS.length)
    expect(Object.keys(BEFORE_SWITCHES).sort()).toEqual([...FEATURE_KEYS].sort())
  })

  test('an older instance that sends no switch reads as one from before it', () => {
    const s = siteSettings({} as never)
    expect(s.calls).toBe(true)
    expect(s.public_reading).toBe(true)
    expect(s.friend_requests).toBe(true)
    expect(s.p2p_attachments).toBe(true)
    expect(s.outgoing_webhooks).toBe(false)
    expect(s.gifs).toBe(false)
    expect(siteSettings({ calls: false } as never).calls).toBe(false)
  })
})
