import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { FeaturesSection } from '../../components/admin/features'
import { PolicyOptions } from '../../components/admin/policy_options'
import {
  changedOptions,
  matchesOption,
  mostOpen,
  optionLock,
  optionTitle,
  type AccessOption,
} from '../admin/access'
import { isSocialControl, SOCIAL_KEYS } from '../admin/social'
import { applyWarning, CAP_WARNING, configPatch, patchFor, saveWarning } from '../admin_config'
import { adminRow, featureSearchRows } from '../admin_rows'
import { AccountProvider } from '../client/react'
import { searchRows } from '../settings_search'
import type { ConfigControl } from '../types'
import { testAccount } from './test_account'

const control = (key: string, changes: Partial<ConfigControl> = {}): ConfigControl => ({
  key,
  env: 'FEATURE_' + key.toUpperCase(),
  value: 'off',
  config: 'on',
  same: false,
  pinned: false,
  ...changes,
})

const cap = (key: string, allowed = true): AccessOption => ({
  key,
  label: key.replaceAll('_', ' '),
  kind: 'boolean',
  class: 'cap',
  locked: false,
  choices: null,
  min: null,
  max: null,
  zero_unlimited: false,
  site_value: allowed,
  default_value: allowed,
})

test('the 20 social controls have searchable Features rows and single-key boolean patches', () => {
  const rows = featureSearchRows().filter(row => row.section === 'features')
  const sections = [{ id: 'features', label: 'Features', rows }]
  const find = (query: string) => searchRows(sections, query, 100).map(hit => hit.row.id)
  const keys = find('social').filter(isSocialControl)
  expect(keys).toHaveLength(20)
  expect(keys.sort()).toEqual([...SOCIAL_KEYS].sort())
  for (const key of SOCIAL_KEYS) {
    const row = adminRow(key)
    expect(row?.kind).toBe('switch')
    expect(row?.env).toBe(control(key).env)
    expect(row?.label).toBe(optionTitle(key))
    expect(Object.entries(patchFor(key, 'on') ?? {})).toEqual([[key, true]])
    expect(Object.entries(patchFor(key, 'off') ?? {})).toEqual([[key, false]])
  }
  for (const key of [
    'activitypub_receive',
    'activitypub_publish',
    'recommend_posts',
    'chronological',
  ]) {
    expect(adminRow(key)).toBeUndefined()
    expect(isSocialControl(key)).toBe(false)
  }
  for (const [key, query] of [
    ['guest_posts', 'signed out'],
    ['social_ranking', 'newest first'],
    ['activitypub', 'fediverse'],
    ['post_notices', 'mentions'],
    ['post_bookmarks', 'read later'],
  ]) {
    expect(find(query)).toContain(key)
    expect(matchesOption(cap(key), query)).toBe(true)
  }
})

test('Features uses site values, honors config locks and explains guest access and chronology', () => {
  const account = testAccount('operator')
  const state = account.store.getInitialState()
  Object.assign(state, {
    settings: { ...state.settings, guest_posts: false },
    publicSettings: {
      ...state.settings,
      guest_posts: true,
      activitypub: false,
      social_ranking: true,
    },
  })
  Object.assign(account.adminConfig.getInitialState(), {
    config: {
      controls: [
        control('guest_posts', { value: 'on', config: null }),
        control('social_ranking', { value: 'on', config: null }),
        control('activitypub', { source: 'file' }),
      ],
      limits: [],
    },
  })
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <FeaturesSection />
    </AccountProvider>
  )
  const row = (key: string) => {
    const start = html.indexOf(`id="row-${key}"`)
    expect(start).toBeGreaterThan(0)
    const end = html.indexOf('id="row-', start + 1)
    return html.slice(start, end < 0 ? undefined : end)
  }
  expect(row('guest_posts')).toContain('aria-checked="true"')
  expect(row('guest_posts')).toContain('Guests cannot post or interact')
  expect(row('guest_posts')).not.toContain('disabled=""')
  expect(row('social_ranking')).toContain('Chronological order is the default')
  expect(row('activitypub')).toContain('aria-checked="false"')
  expect(row('activitypub')).toContain('disabled=""')
  expect(row('activitypub')).toContain('Set in the config file')
  expect(row('post_video')).toContain('disabled=""')
})

test('ActivityPub needs explicit confirmation even alongside other config changes', () => {
  const ap = control('activitypub')
  const warning = saveWarning(ap.key, 'off', 'on')
  expect(warning).toContain('ActivityPub')
  expect(warning).toContain('opt in separately')
  expect(warning).toContain('each public post')
  expect(applyWarning([ap])).toBe(warning)
  const combined = applyWarning([
    ap,
    control('upload_expiry_max_days', { value: '0', config: '7' }),
  ])
  expect(combined).toContain(warning)
  expect(combined).toContain(CAP_WARNING)
  expect(applyWarning([{ ...ap, pinned: true }])).toBeNull()
  expect(configPatch([{ ...ap, pinned: true }])).toEqual({})
  expect(saveWarning(ap.key, 'on', 'off')).toBeNull()
  expect(saveWarning(ap.key, 'on', 'on')).toBeNull()
})

test('profile and account controls retain inheritance, site caps and individual consent', () => {
  const options = SOCIAL_KEYS.map(key => cap(key, key !== 'activitypub'))
  expect(optionLock({ ...cap('activitypub'), site_value: null }, false)).toBe(
    'Site permission unavailable.'
  )
  const html = renderToStaticMarkup(
    <PolicyOptions
      options={options}
      inherited={{ guest_posts: false }}
      values={{ activitypub: true }}
      change={() => {}}
    />
  )
  expect(html.match(/data-profile-option=/g)).toHaveLength(20)
  expect(html).toContain('Posts and feeds only')
  expect(html).toContain('Guest viewing of public posts')
  expect(html).toContain('Profile (Off)')
  expect(html).toContain('Chronological order is the default')
  expect(html).toContain('Authors must opt in')
  expect(html).toContain('opt in separately')
  expect(html).toContain('Off site-wide.')
  expect(html).toMatch(/data-profile-option="activitypub"[^]*?<select[^>]*disabled=""/)
  expect(html.match(/<select[^>]*disabled=""/g)).toHaveLength(1)
})

test('Most open preserves inherited, denied and previously granted social caps', () => {
  const options = SOCIAL_KEYS.map(key => cap(key))
  expect(mostOpen(options, {})).toEqual({})
  const values = { guest_posts: false, post_media: true, activitypub: false, future: 'keep' }
  expect(mostOpen(options, values)).toEqual(values)
  expect(mostOpen([cap('activitypub', false)], values)).toEqual(values)
  expect(changedOptions(values, { ...values, post_video: true })).toEqual({ post_video: true })
})
