import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { SignOnEditor } from '../../components/admin/sso_rules'
import { EditUserAccess } from '../../components/admin/user_access'
import { moveRule, profileChoice, signOnChanges, type SignOnSettings } from '../admin/sso_rules'
import { configPatch, patchFor } from '../admin_config'
import { AccountProvider } from '../client/react'
import type { AdminConfig } from '../types'
import { testAccount } from './test_account'

const data: SignOnSettings = {
  enabled: true,
  profiles: [
    { key: 'default', name: 'Default' },
    { key: 'support', name: 'Help desk' },
  ],
  group_profiles: [
    { group: ' Support ', profile: 'support' },
    { group: 'support', profile: 'default' },
  ],
  unmatched: 'refuse',
  warnings: [{ username: 'alice', provider: 'work', profile: 'Help desk' }],
  pinned_profiles: [],
}

test('rules preserve group spelling, priority and the original list', () => {
  const before = data.group_profiles
  const moved = moveRule(before, 1, -1)
  expect(moved).toEqual([before[1], before[0]])
  expect(before[0].group).toBe(' Support ')
  expect(moveRule(moved, 0, 1)).toEqual(before)
  expect(moveRule(before, 0, -1)).toBe(before)
  expect(moveRule(before, 1, 1)).toBe(before)
  const edit = signOnChanges(data, moved, 'refuse', false, false)
  expect(edit).toEqual({ dirty: true, invalid: false, body: { group_profiles: moved } })
  expect(signOnChanges(data, [], 'refuse', false, false).body).toEqual({ group_profiles: [] })
})

test('locked and unchanged controls stay out of both update bodies', () => {
  expect(signOnChanges(data, [], 'support', true, false).body).toEqual({ unmatched: 'support' })
  expect(signOnChanges(data, [], 'support', false, true).body).toEqual({ group_profiles: [] })
  expect(signOnChanges(data, [], 'support', true, true).dirty).toBe(false)
  expect(signOnChanges(data, data.group_profiles, 'refuse', false, false).dirty).toBe(false)
  expect(patchFor('sso_group_profiles', '[]')).toBeNull()
  expect(patchFor('sso_unmatched', 'refuse')).toBeNull()
  expect(configPatch(config().controls)).toEqual({})
})

test('keys precede names and an unavailable target never turns into Default', () => {
  const choices = [{ key: 'a', name: 'Support' }, ...data.profiles]
  expect(profileChoice(choices, 'support')?.name).toBe('Help desk')
  expect(profileChoice(choices, ' HELP DESK ')?.key).toBe('support')
  expect(profileChoice(choices, 'gone')).toBeUndefined()
  for (const rule of [
    { group: 'all', profile: 'gone' },
    { group: ' ', profile: 'support' },
  ])
    expect(signOnChanges(data, [rule], 'refuse', false, false).invalid).toBe(true)
  expect(signOnChanges(data, [], 'gone', false, false).invalid).toBe(true)
})

function config(file = false, pinned = false) {
  return {
    sso_rules_enabled: true,
    file: { path: '/etc/rchat/rchat.toml' },
    controls: [
      {
        key: 'sso_group_profiles',
        env: 'SSO_GROUP_PROFILES',
        config: '[]',
        value: '[]',
        source: file ? 'file' : 'page',
        pinned: false,
      },
      {
        key: 'sso_unmatched',
        env: 'SSO_UNMATCHED',
        config: 'refuse',
        value: 'refuse',
        source: 'env',
        pinned,
      },
    ],
  } as unknown as AdminConfig
}

function editor(settings: SignOnSettings, site = config()) {
  const account = testAccount('root')
  account.adminConfig.getInitialState().config = site
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <SignOnEditor data={settings} saved={() => {}} />
    </AccountProvider>
  )
}

test('the editor exposes both anchors, rule movement and missing-group warnings only with sign-on', () => {
  expect(editor({ ...data, enabled: false })).toBe('')
  const html = editor(data)
  for (const text of [
    'id="row-sso_group_profiles"',
    'id="row-sso_unmatched"',
    'Move rule up',
    'Move rule down',
    'Remove rule',
    'Add rule',
    'Refuse sign-in',
    'alice',
    'sign-in had no group list',
    'work',
    'Help desk',
  ])
    expect(html).toContain(text)
  expect(html.indexOf('value=" Support "')).toBeLessThan(
    html.indexOf('value="support"', html.indexOf('Rule 2'))
  )
  const missing = editor({ ...data, unmatched: 'former-team' })
  expect(missing).toContain('former-team (unavailable)')
  expect(missing).toMatch(/<option[^>]+value="former-team"[^>]*selected/)
})

test('the editor shows each lock and disables only the controls owned by it', () => {
  const file = editor(data, config(true))
  expect(file).toContain('Set in the config file')
  expect(file).toContain('/etc/rchat/rchat.toml')
  expect(file).not.toContain('Add rule')
  expect(file.match(/<select[^>]*disabled/g)).toHaveLength(2)
  const pinned = editor(data, config(false, true))
  expect(pinned).toContain('Set in the server config')
  expect(pinned).toContain('SSO_UNMATCHED')
  expect(pinned).toContain('Add rule')
  expect(pinned.match(/<select[^>]*disabled/g)).toHaveLength(1)
})

test('SCIM requests identify the kept profile and where the pin can be released', () => {
  const title = 'SCIM requests blocked by a pinned profile'
  expect(editor(data)).not.toContain(title)
  const pins = {
    ...data,
    pinned_profiles: [
      { username: 'bob', kept: 'Default', requested: 'Editors', file: false },
      { username: 'carol', kept: 'Students', requested: 'Visitors', file: true },
    ],
  }
  expect(editor({ ...pins, enabled: false })).toBe('')
  const html = editor(pins)
  expect(html).toContain(title)
  expect(html).toContain('Let sign-on decide')
  expect(html).toContain('too many groups to send')
  const bob = html.slice(html.indexOf('bob'), html.indexOf('carol'))
  for (const text of ['kept', 'Default', 'SCIM requested', 'Editors', 'Set by a site admin'])
    expect(bob).toContain(text)
  const carol = html.slice(html.indexOf('carol'))
  for (const text of ['Students', 'Visitors', 'Set in the config file', '/etc/rchat/rchat.toml'])
    expect(carol).toContain(text)
})

test('the refusal action stays distinct from a profile with the reserved key', () => {
  const html = editor({
    ...data,
    profiles: [...data.profiles, { key: 'refuse', name: 'Guests' }],
    unmatched: 'Guests',
  })
  const fallback = html.slice(html.indexOf('id="row-sso_unmatched"'))
  expect(fallback.match(/value="refuse"/g)).toHaveLength(1)
  expect(fallback).toMatch(/<option[^>]+value="Guests"[^>]*selected/)
})

test('an administrator can pin the current assignment, including Default, or release a site pin', () => {
  const account = testAccount('root')
  account.adminConfig.getInitialState().config = config()
  const render = (source: string | null, locked = false) => {
    const policy = {
      uid: 8,
      source,
      locked,
      profile_id: null,
      registered_with: null,
      scim_profile: null,
      values: {},
      origins: {},
      exceptions: {},
      capped: [],
    }
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <EditUserAccess
          username="alice"
          policy={policy}
          profiles={[
            {
              id: 1,
              name: 'Default',
              is_default: true,
              source: 'site',
              archived: false,
              label: null,
              message: null,
              members: 2,
              rev: 1,
              values: {},
              listed: [],
              auto_join: [],
            },
          ]}
          options={[]}
          refresh={() => {}}
        />
      </AccountProvider>
    )
  }
  for (const source of [null, 'code', 'sso_rule', 'scim_rule', 'scim_attr']) {
    const html = render(source)
    expect(html).toContain('Keep this profile at sign-in')
    expect(html).not.toContain('Let sign-on decide')
  }
  expect(render('site')).toContain('Let sign-on decide')
  expect(render('file', true)).not.toContain('Let sign-on decide')
  expect(render(null, true)).not.toContain('Keep this profile at sign-in')
})
