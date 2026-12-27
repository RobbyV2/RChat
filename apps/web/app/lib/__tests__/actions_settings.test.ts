import { beforeAll, expect, test } from 'bun:test'
import { paletteCtx } from '../actions/ctx'
import { goActions } from '../actions/global'
import { paletteCommands } from '../actions/palette'
import { defineAction, isolateActions } from '../actions/registry'
import { settingsActions } from '../actions/settings'
import { rank } from '../palette'
import { Secret } from '../secret'
import type { RChatState } from '../store_types'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'

beforeAll(() => {
  own(isolateActions(), restore => restore())
  for (const action of [...goActions, ...settingsActions]) defineAction(action)
})

function session() {
  const account = testAccount('alice')
  const { store } = account
  store.setState(s => ({
    token: Secret.of('token'),
    settings: { ...s.settings, oauth_provider: true, two_factor: true, personal_tokens: true },
  }))
  const state = store.getState()
  const commands = (patch: Partial<RChatState> = {}) =>
    paletteCommands(paletteCtx({ ...state, ...patch }, account))
  const ids = (patch: Partial<RChatState>) => commands(patch).map(row => row.id)
  return { state, commands, ids }
}

test('palette phrases lead to the matching command or settings section', () => {
  const rows = session().commands()
  for (const [query, id] of [
    ['mail', 'letters'],
    ['compose', 'new_letter'],
    ['personal settings', 'settings_profile'],
    ['account security', 'security.open'],
    ['MFA', 'two_factor.setup'],
    ['API token', 'tokens.create'],
    ['app permissions', 'apps.connected'],
    ['manage plugins', 'settings_developer'],
    ['blocked accounts', 'settings_privacy'],
    ['muted channels', 'settings_notifications'],
    ['muted accounts', 'settings_social'],
    ['guest viewing', 'settings_social'],
    ['ActivityPub', 'settings_social'],
    ['timeline preferences', 'settings_social'],
    ['post notifications', 'settings_social'],
    ['post media', 'settings_social'],
    ['clear index', 'settings_palette'],
  ])
    expect(rank(rows, query, {}, 0)[0]?.item.id).toBe(id)
})

test('aliases follow the account, social, privacy and mailbox gates', () => {
  const { ids } = session()
  for (const patch of [{ guest: true }, { me: null }, { authExpired: true }, { signedOut: true }]) {
    const available = ids(patch)
    expect(available).not.toContain('settings_social')
    expect(available).not.toContain('letters')
    expect(available).not.toContain('new_letter')
  }
  expect(ids({ token: null })).not.toContain('settings_social')
  const streaming = ids({ streamer: true })
  expect(streaming).not.toContain('letters')
  expect(streaming).not.toContain('new_letter')
  const guest = ids({ guest: true })
  expect(guest).toContain('settings_palette')
  for (const id of ['settings_privacy', 'security.open', 'settings_developer', 'apps.connected'])
    expect(guest).not.toContain(id)
})

test('connected apps remain reviewable when registration is disabled', () => {
  const { ids, state } = session()
  const settings = {
    ...state.settings,
    oauth_provider: false,
    two_factor: false,
    personal_tokens: false,
  }
  const available = ids({ settings })
  expect(available).toContain('apps.connected')
  expect(available).not.toContain('settings_developer')
  expect(available).not.toContain('two_factor.setup')
  expect(available).not.toContain('tokens.create')
  expect(ids({ settings: { ...settings, oauth_provider: undefined } })).not.toContain(
    'apps.connected'
  )
})
