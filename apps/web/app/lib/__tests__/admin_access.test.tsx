import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  adminRemoval,
  allowedChoices,
  changedOptions,
  codeLimits,
  dmShortcuts,
  limitRange,
  mostOpen,
  moveNames,
  profileChanges,
  profileList,
  profilePasswords,
  profileServers,
  optionLock,
  type AccessOption,
  type AccessProfile,
  type RegistrationCode,
  type SiteAdmins,
} from '../admin/access'
import { ProfileEditor } from '../../components/admin/profiles'
import { CodeList, RegistrationCodeReveal } from '../../components/admin/registration_codes'
import { AdminRoster } from '../../components/admin/site_admins'
import { SignInStep } from '../../components/sign_in_step'
import { RegistrationNotice } from '../../components/registration_code'
import { AccountProvider } from '../client/react'
import { useStore } from '../store'
import { me } from './fixtures'
import { testAccount } from './test_account'

const initial = useStore.getInitialState()
const saved = { ...initial }
afterEach(() => {
  Object.assign(initial, saved)
})

const signIn = () =>
  Object.assign(initial, { token: 'tok', me: me('root', { is_site_admin: true }) })
const option = (key: string, changes: Partial<AccessOption> = {}): AccessOption => ({
  key,
  label: key,
  kind: 'boolean',
  class: 'account',
  default_value: true,
  site_value: true,
  choices: null,
  min: null,
  max: null,
  zero_unlimited: false,
  locked: true,
  ...changes,
})
const catalog = [
  option('dm_writes', { class: 'profile_only', locked: false }),
  option('letters'),
  option('p2p', { class: 'cap', locked: false }),
  option('backup_phrase'),
  option('require_backup_phrase', {
    class: 'floor',
    locked: false,
    site_value: false,
    default_value: false,
  }),
  option('calls', { class: 'cap', locked: false, site_value: false, default_value: false }),
  option('profile_visibility', {
    kind: 'choice',
    class: 'cap',
    locked: false,
    choices: ['everyone', 'public_servers', 'shared'],
    site_value: 'public_servers',
    default_value: 'shared',
  }),
  option('servers_scope', {
    class: 'profile_only',
    locked: false,
    kind: 'choice',
    choices: ['any', 'listed'],
    site_value: 'any',
    default_value: 'any',
  }),
  option('message_chars', {
    class: 'limit',
    kind: 'number',
    min: 1,
    max: 999,
    default_value: 150,
    site_value: 150,
  }),
]
const profile = {
  id: 2,
  name: 'Group B',
  label: 'Class',
  message: 'Welcome',
  is_default: false,
  archived: false,
  rev: 3,
  source: 'site',
  members: 4,
  values: { dm_writes: false, backup_phrase: false, servers_scope: 'listed' },
  listed: ['club'],
  auto_join: ['club'],
} satisfies AccessProfile

test('changed settings preserve false and zero, and clear only the removed overrides', () => {
  expect(
    changedOptions({ keep: true, clear: false, lower: 10 }, { keep: true, lower: 0, off: false })
  ).toEqual({ clear: null, lower: 0, off: false })
  expect(changedOptions({ one: 'a' }, { one: 'a' })).toEqual({})
})

test('account and code creation use the selected profile’s password setting', () => {
  const allows = (value: unknown, site: boolean) =>
    profilePasswords([{ ...profile, values: { password_login: value } }], profile.id, site)
  expect(allows(true, false)).toBe(true)
  expect(allows(false, true)).toBe(false)
  expect(allows('true', true)).toBe(false)
  expect(profilePasswords([profile], profile.id, true)).toBe(true)
  expect(profilePasswords([profile], null, false)).toBe(false)
  expect(profilePasswords([], profile.id, true)).toBe(false)
})

test('Most open respects caps and floors and preserves unrecognized extensions', () => {
  const cap = catalog.find(o => o.key === 'profile_visibility')!
  expect(allowedChoices(cap)).toEqual(['public_servers', 'shared'])
  const floor = option('require_totp', { class: 'floor', locked: false })
  const result = mostOpen([...catalog, floor, option('pow_required')], {
    future: 'unknown',
    message_chars: 70,
    calls: true,
    require_totp: false,
  })
  expect(result).toEqual({
    dm_writes: true,
    letters: true,
    p2p: true,
    backup_phrase: true,
    require_backup_phrase: false,
    profile_visibility: 'public_servers',
    servers_scope: 'any',
    future: 'unknown',
    pow_required: false,
  })
  expect(optionLock(floor, false)).toBe('Required site-wide.')
  expect(optionLock(catalog[1], true)).toBe('Change this in Features.')
  expect(optionLock(catalog[1], false)).toBeNull()
  expect(optionLock(catalog[5], false)).toBe('Off site-wide.')
})

test('limits distinguish zero capacity from an unlimited instance and prevent increases', () => {
  const limit = option('upload_mib', {
    kind: 'number',
    class: 'limit',
    max: 1000,
    min: 0,
    site_value: 0,
  })
  expect(limitRange(limit)).toEqual({ min: 0, max: 0 })
  expect(limitRange({ ...limit, zero_unlimited: true })).toEqual({ min: 0, max: 1000 })
  expect(limitRange({ ...limit, zero_unlimited: true, site_value: 20 })).toEqual({
    min: 1,
    max: 20,
  })
})

test('turning DMs off leaves Letters and P2P separate and offers only applicable shortcuts', () => {
  expect(dmShortcuts(catalog, {}, {}, false)).toEqual([])
  expect(dmShortcuts(catalog, profile.values, {}, false).map(o => o.key)).toEqual([
    'letters',
    'p2p',
  ])
  expect(
    dmShortcuts(catalog, { letters: false }, { dm_writes: false }, false).map(o => o.key)
  ).toEqual(['p2p'])
  expect(dmShortcuts(catalog, { dm_writes: false, p2p: false }, {}, true)).toEqual([])
})

test('the editor exposes profile lists and required protections and keeps file settings read-only', () => {
  signIn()
  const render = (row: AccessProfile) =>
    renderToStaticMarkup(
      <ProfileEditor catalog={catalog} profile={row} close={() => {}} saved={() => {}} />
    )
  const html = render(profile)
  for (const line of [
    'Most open',
    'Listed servers',
    'Join automatically',
    'Also turn off Letters',
    'Also turn off P2P',
    'Backup phrases are off',
    'Off site-wide',
    'Members',
    'Codes',
    'Save profile',
  ])
    expect(html).toContain(line)
  const locked = render({ ...profile, source: 'file' })
  expect(locked).toContain('Set in the config file.')
  expect(locked).not.toContain('Save profile')
  expect(locked).not.toContain('Most open')
  expect(locked).not.toContain('Also remove memberships outside this list')
  const base = render({ ...profile, is_default: true, values: {}, listed: [], auto_join: [] })
  expect(base).toContain('Change this in Features.')
  expect(base).not.toContain('Most open')
})

const site: SiteAdmins = {
  exclusive: false,
  minimum: 1,
  admins: ['root', 'alice'].map((username, i) => ({
    username,
    display_name: username,
    uid: i + 1,
    added_by: null,
    since: 10,
    usable: i === 0,
    source: 'site',
    locked: false,
  })),
}

test('only usable administrators count and file locks and the zero-admin confirmation are distinct', () => {
  const [root, alice] = site.admins
  expect(adminRemoval(site, root).reason).toContain('Add another')
  expect(adminRemoval(site, alice)).toEqual({ reason: null, last: false })
  expect(adminRemoval({ ...site, minimum: 0 }, root)).toEqual({ reason: null, last: true })
  expect(adminRemoval(site, { ...alice, locked: true }).reason).toContain('config file')
  signIn()
  const html = renderToStaticMarkup(<AdminRoster site={site} refresh={() => {}} />)
  expect(html).toContain('Stop being a site admin')
  expect(html).toContain('Add another site admin who can sign in first')
  expect(html.match(/Account actions/g)).toHaveLength(1)
  expect(html).toContain('New temporary password')
  expect(html).toContain('Sign out everywhere')
  expect(
    renderToStaticMarkup(<AdminRoster site={{ ...site, exclusive: true }} refresh={() => {}} />)
  ).not.toContain('Add site admin')
})

test('code limits use seconds, reject impossible edits and distinguish never from a missing date', () => {
  const now = 1700000000
  expect(codeLimits('one', '', 0, '7', '', now)).toEqual({
    max_uses: 1,
    expires_at: now + 7 * 86400,
  })
  expect(codeLimits('unlimited', '', 40, 'never', '', now)).toEqual({
    max_uses: null,
    expires_at: null,
  })
  for (const value of ['0', '2', '-1', '2.5', 'NaN'])
    expect(codeLimits('number', value, 3, 'never', '', now)).toHaveProperty('error')
  expect(codeLimits('number', '3', 3, 'never', '', now)).toEqual({ max_uses: 3, expires_at: null })
  expect(codeLimits('one', '', 0, 'until', '', now)).toHaveProperty('error')
  expect(codeLimits('one', '', 0, 'until', '2001-01-01T10:00', now)).toHaveProperty('error')
})

test('the admin list, one-time reveal and registration preview show the appropriate fields', () => {
  signIn()
  const row: RegistrationCode = {
    id: 8,
    label: 'Private row',
    profile_id: profile.id,
    servers: ['club'],
    max_uses: 1,
    uses: 0,
    expires_at: null,
    revoked_at: null,
    created_at: 100,
    created_by: 'root',
    source: 'site',
    grants_site_admin: false,
    status: 'live',
  }
  const code = 'one-two-three-four'
  const list = renderToStaticMarkup(
    <CodeList
      rows={[row, { ...row, id: 9, label: 'Other profile', profile_id: null }]}
      profiles={[profile]}
      fixedProfile={profile}
      edit={() => {}}
      refresh={() => {}}
    />
  )
  expect(list).toContain(row.label!)
  expect(list).toContain(profile.name)
  expect(list).not.toContain('Other profile')
  expect(list).not.toContain(code)
  const all = renderToStaticMarkup(
    <CodeList rows={[row]} profiles={[profile]} edit={() => {}} refresh={() => {}} />
  )
  expect(all).toContain('Any profile')
  expect(all).toContain('Revoke')
  const issued = renderToStaticMarkup(
    <RegistrationCodeReveal issued={{ registration: row, code }} close={() => {}} />
  )
  expect(issued).toContain('Copy app link')
  expect(issued.match(/one-two-three-four/g)).toHaveLength(1)
  expect(issued).toMatch(/<code[^>]+streamer[^>]*>one-two-three-four/)
  const preview = renderToStaticMarkup(
    <RegistrationNotice
      checked={{ code, label: 'Class', servers: ['Club'] }}
      disabled={false}
      change={() => {}}
    />
  )
  expect(preview).toContain('Class')
  expect(preview).toContain('Club')
  expect(preview).toMatch(/role="status"[^>]*wrap-anywhere[^>]*basis-40/)
  expect(preview).not.toContain(code)
  expect(preview).not.toContain('Private row')
  expect(preview).not.toContain(profile.name)
})

test('bulk usernames are distinct and preserve punctuation and internal spaces', () => {
  expect(moveNames(' Alice \r\nBOB\nAlice\n\nAda Lovelace\nwill,smith')).toEqual([
    'alice',
    'bob',
    'ada lovelace',
    'will,smith',
  ])
  expect(moveNames('   \n')).toEqual([])
})

test('the profile picker previews only automatic joins inside its allowed server list', () => {
  const defaults = { ...profile, id: 1, is_default: true, auto_join: [], listed: ['main'] }
  const selected = { ...profile, auto_join: ['club', 'stranger'] }
  expect(profileServers([defaults, selected], 2, ['main'])).toEqual({
    joins: ['club'],
    listed: ['club'],
  })
  expect(profileServers([defaults], null, ['main', 'other'])).toEqual({
    joins: ['main'],
    listed: ['main'],
  })
  expect(
    profileServers(
      [{ ...profile, values: { servers_per_account: 1 }, auto_join: ['club', 'team'] }],
      2,
      []
    )
  ).toEqual({ joins: ['club'], listed: null })
  expect(
    profileServers(
      [{ ...profile, values: { servers_per_account: 1 }, auto_join: ['club', 'team'] }],
      2,
      ['team', 'other']
    )
  ).toEqual({ joins: ['team'], listed: null })
})

test('inherited and empty lists stay distinct in profile previews, edits and copies', () => {
  signIn()
  const base = { ...profile, id: 1, is_default: true, auto_join: [], listed: ['main'] }
  const inherited = { ...profile, auto_join: [], listed: [] }
  const empty = {
    ...inherited,
    values: { ...inherited.values, servers_listed: [], servers_auto_join: [] },
  }
  const preview = (row: AccessProfile) => profileServers([base, row], row.id, ['main'])
  expect(preview(inherited)).toEqual({ listed: ['main'], joins: ['main'] })
  expect(preview(empty)).toEqual({ listed: [], joins: [] })
  expect(preview({ ...empty, values: { servers_auto_join: [] } })).toEqual({
    listed: ['main'],
    joins: [],
  })
  for (const row of [empty, inherited, profile]) {
    const listed = profileList(row, 'listed')
    const auto = profileList(row, 'auto_join')
    expect(profileChanges(row, row.values, listed, auto)).toEqual({ values: {} })
    const copy = profileChanges(null, row.values, listed, auto)
    expect(copy).toEqual({
      values: profile.values,
      ...(row === inherited ? {} : { listed: row.listed, auto_join: row.auto_join }),
    })
    const html = renderToStaticMarkup(
      <ProfileEditor
        catalog={catalog}
        profile={row}
        defaultListed={base.listed}
        close={() => {}}
        saved={() => {}}
      />
    )
    expect(html).toContain('Use Default’s automatic joins')
    expect(html.includes('>main</span>')).toBe(row === inherited)
  }
  expect(profileChanges(empty, empty.values, null, null)).toEqual({
    values: {},
    listed: null,
    auto_join: null,
  })
  expect(profileChanges(inherited, inherited.values, [], [])).toEqual({
    values: {},
    listed: [],
    auto_join: [],
  })
})

test('a registration link never displays credentials until the code succeeds', () => {
  const account = testAccount('alice', 'https://signups.example:8443')
  const render = (
    mode: 'codes' | 'open' | 'closed' | 'sso',
    initialCode = '',
    passwords = true
  ) => {
    Object.assign(account.store.getInitialState(), {
      token: null,
      me: null,
      instance: {
        auth: {
          registration: mode,
          password_login: passwords,
          providers: [{ id: 'office', name: 'Office' }],
        },
      },
      settings: { ...saved.settings, password_login: passwords, registration: mode },
    })
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <SignInStep initialCode={initialCode} onSuccess={() => {}} />
      </AccountProvider>
    )
  }
  const required = render('codes')
  expect(required).toContain('Sign-up needs a registration code.')
  expect(required).toContain('signups.example:8443')
  expect(required).not.toContain('autoComplete="username"')
  expect(required).not.toContain('Sign up without a code')
  const optional = render('open', 'one-two-three-four')
  expect(optional).toContain('Sign up without a code')
  expect(optional).not.toContain('autoComplete="new-password"')
  const noCode = render('open')
  expect(noCode).toContain('Have a registration code?')
  expect(noCode).toContain('autoComplete="new-password"')
  for (const label of ['Sign in or create an account', 'Password type', 'Avatar'])
    expect(noCode).toContain(`class="action-grid" role="group" aria-label="${label}"`)
  const closed = render('closed', 'one-two-three-four')
  expect(closed).toContain('Password sign-ups are closed on')
  expect(closed).toContain('signups.example:8443')
  expect(closed).not.toContain('one-two-three-four')
  for (const mode of ['codes', 'open'] as const) {
    const byProfile = render(mode, 'one-two-three-four', false)
    expect(byProfile).toContain('Sign-up needs a registration code.')
    expect(byProfile).not.toContain('Sign up without a code')
    expect(byProfile).not.toContain('autoComplete="new-password"')
  }
  expect(render('sso', 'one-two-three-four', false)).toContain('Password sign-ups are closed on')
})
