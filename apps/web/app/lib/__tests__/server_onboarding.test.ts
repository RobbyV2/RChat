import { expect, test } from 'bun:test'
import type { MyJoining, OnboardingConfig } from '../automation_source'
import type { ChannelEntry, ChannelsState, EndingsState } from '../place/channels'
import { curated, initialGuide, localProgress, updateGuide } from '../server_onboarding'

const config: OnboardingConfig = {
  enabled: true,
  default_channels: ['general'],
  questions: [{ id: 'topic', options: [{ id: 'art', channels: ['gallery'], roles: ['artist'] }] }],
  welcome: {
    todos: [
      { id: 'check', kind: 'custom' },
      { id: 'role', kind: 'pick_roles' },
    ],
  },
}
const me: MyJoining = {
  state: 'in',
  rulesDue: null,
  rulesVersion: null,
  answers: { topic: ['art'] },
  missing: [],
}

test('new identities get defaults and answers, previous members keep all channels', () => {
  const existing = initialGuide(config, true)
  const fresh = initialGuide(config, false)
  expect(localProgress(config, me, existing).mode).toBe('all')
  expect(localProgress(config, me, existing).welcomeDue).toBe(false)
  expect(localProgress(config, me, fresh)).toEqual({
    mode: 'picked',
    picked: ['general', 'gallery'],
    todos: ['role'],
    welcomeDue: true,
  })
  expect(localProgress(config, { ...me, state: 'pending' }, fresh).welcomeDue).toBe(false)
  expect(localProgress(config, me, updateGuide(fresh, { seen: true })).welcomeDue).toBe(false)
  expect(initialGuide({}, false).mode).toBe('all')
})

test('manual hides override suggested channels without affecting another identity', () => {
  const first = initialGuide(config, false)
  const second = initialGuide(config, false)
  const changed = updateGuide(first, { mode: 'picked', show: ['offtopic'], hide: ['general'] })
  const done = updateGuide(updateGuide(changed, { todo: 'check' }), { todo: 'check' })
  expect(localProgress(config, me, done).picked).toEqual(['gallery', 'offtopic'])
  expect(localProgress(config, me, done).todos).toEqual(['check', 'role'])
  expect(localProgress(config, { ...me, answers: {} }, done).picked).toEqual(['offtopic'])
  expect(localProgress(config, me, second).picked).toEqual(['general', 'gallery'])
  expect(localProgress(config, me, second).todos).toEqual(['role'])
  const reset = updateGuide(done, { mode: 'all', show: ['general'], hide: ['offtopic'] })
  expect(localProgress(config, me, reset).picked).toEqual(['general', 'gallery'])
})

test('the sidebar keeps active, connected, mentioned and open thread channels without altering permissions or order', () => {
  const channels: ChannelEntry[] = [
    'active',
    'unselected',
    'mentioned',
    'thread',
    'general',
    'voice',
  ].map(key => ({
    key,
    name: key,
    active: key === 'active',
    connected: key === 'voice',
    private: false,
    kind: key === 'voice' ? 'voice' : 'text',
  }))
  const state: ChannelsState = {
    ready: true,
    ownPlace: false,
    canManage: false,
    uncategorized: channels,
    loose: channels.map(channel => ({ kind: 'channel', channel })),
    categories: [],
    empty: null,
  }
  const ends: EndingsState = {
    ask: [],
    server: null,
    voices: new Map(),
    of: new Map([
      [
        'mentioned',
        {
          scope: { kind: 'channel', id: 1, server: 'club' },
          muted: true,
          bold: false,
          pings: 1,
          mentioned: true,
          unread: true,
          typers: [],
        },
      ],
    ]),
  }
  const progress = localProgress(config, me, initialGuide(config, false))
  const view = curated(state, ends, progress, 'thread')
  expect(view.uncategorized.map(c => c.key)).toEqual([
    'active',
    'mentioned',
    'thread',
    'general',
    'voice',
  ])
  expect(view.loose.length).toBe(5)
  expect(curated(state, ends, { ...progress, mode: 'all' }, null)).toBe(state)
  expect(state.loose.length).toBe(6)
})
