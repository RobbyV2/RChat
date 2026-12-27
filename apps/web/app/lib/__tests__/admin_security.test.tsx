import { afterEach, beforeEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  SecuritySection,
  ProtectionOverview,
  AccountProtections,
} from '../../components/admin/security'
import { AccountFacts, AccountRows, UsersSection } from '../../components/admin/users'
import { useConfigStore } from '../../components/admin/config_state'
import {
  factorLabel,
  maxDeadline,
  mayExtend,
  newDeadline,
  protectionFilter,
  protectionFilters,
} from '../admin/security'
import { featureSearchRows } from '../admin_rows'
import type { AdminAccount, AdminProtections, RequiredProtection } from '../api/gen'
import { localInput } from '../scheduled'
import type { AdminConfig } from '../types'
import { useStore } from '../store'
import { me, user } from './fixtures'
import { pagesOf } from './helpers/loads'

const initial = useStore.getInitialState()
const saved = { ...initial }
const config = useConfigStore.getInitialState()

beforeEach(() => {
  Object.assign(initial, {
    token: 'tok',
    me: me('root', { is_site_admin: true }),
    adminPage: { section: 'users', item: null, row: 'totp:overdue' },
  })
})

afterEach(() => {
  Object.assign(initial, saved)
  config.config = null
})

const summary: AdminProtections = {
  no_usable_admin: true,
  keys: [
    { key: 'new_password', scope: 'temporary', grace_hours: 0, met: 0, grace: 1, overdue: 2 },
    { key: 'totp', scope: 'admins', grace_hours: 72, met: 5, grace: 3, overdue: 1 },
    { key: 'backup_phrase', scope: 'off', grace_hours: 72, met: 0, grace: 0, overdue: 0 },
  ],
}

const step: RequiredProtection = {
  key: 'backup_phrase',
  label: 'A saved backup phrase',
  state: 'overdue',
  how: 'self',
  deadline: null,
}

const account: AdminAccount = {
  user: user('dana'),
  created_at: 1,
  devices: 2,
  phrase: false,
  phrase_at: null,
  sessions: 1,
  servers: 3,
  sign_in: 'text',
  temporary: null,
  two_factor: 'on',
  two_factor_at: 5,
  protections: [step],
}

test('protection counts name the requirement, the state and the number to open', () => {
  const html = renderToStaticMarkup(<ProtectionOverview summary={summary} />)
  expect(html).toContain('rchat-server user clear-protections')
  expect(html).toContain('Required for site admins')
  expect(html).toContain('aria-label="Authenticator codes, Met, 5"')
  expect(html).toContain('aria-label="Authenticator codes, Setting up, 3"')
  expect(html).toContain('aria-label="Authenticator codes, Limited, 1"')
  expect(html).toContain('Optional')
  expect(html).not.toContain('aria-label="Backup phrases,')
})

test('count links and the Users filter name only built requirements and states', () => {
  for (const group of summary.keys) {
    for (const state of ['grace', 'overdue', 'met']) {
      const filter = `${group.key}:${state}`
      expect(protectionFilter(filter)).toBe(filter)
    }
  }
  expect(protectionFilters()).toHaveLength(9)
  expect(protectionFilter('totp:unknown')).toBe('')
  expect(protectionFilter('passkey:grace')).toBe('')
  const html = renderToStaticMarkup(<UsersSection />)
  expect(html).toContain('value="totp:overdue" selected=""')
  expect(html).toContain('Authenticator codes · Limited')
})

test('the account list and details show setup state, dates and device counts', () => {
  const html = renderToStaticMarkup(<AccountFacts account={account} />)
  expect(html).toContain('On since')
  expect(html).toContain('Remembered devices')
  expect(html).not.toContain('Recovery codes')
  const actions = (mine: boolean) =>
    renderToStaticMarkup(<AccountProtections account={account} mine={mine} />)
  expect(actions(false)).toContain('Give more time')
  expect(actions(false)).toContain('Reset two-factor')
  expect(actions(true)).not.toContain('Reset two-factor')
  const rows = renderToStaticMarkup(
    <AccountRows
      pages={pagesOf([
        {
          ...account.user,
          uid: 2,
          profile_id: null,
          profile_name: 'Default',
          temporary: true,
          phrase: false,
          two_factor: 'provider',
          protections: [step],
        },
      ])}
    />
  )
  expect(rows).toContain('Two-factor by provider')
  expect(rows).toContain('Temporary password')
  expect(rows).toContain('A saved backup phrase · Limited')
  expect(factorLabel(undefined)).toBe('Unknown')
})

test('only a later setup deadline within 30 days is offered', () => {
  const now = 1_800_000_000
  const end = maxDeadline(now)
  const at = (seconds: number) => localInput(seconds * 1000, true)
  expect(mayExtend(step, now)).toBe(true)
  expect(mayExtend({ ...step, key: 'new_password' }, now)).toBe(false)
  expect(mayExtend({ ...step, state: 'met' }, now)).toBe(false)
  expect(mayExtend({ ...step, state: 'grace', deadline: end }, now)).toBe(false)
  expect(newDeadline('', null, now)).toBeNull()
  expect(newDeadline(at(now), null, now)).toBeNull()
  expect(newDeadline(at(end - 10), end - 1, now)).toBeNull()
  expect(newDeadline(at(end + 1), null, now)).toBeNull()
  expect(newDeadline(at(end), now + 60, now)).toBe(end)
})

test('the Security section shows settings sources and limits repair to protection controls', () => {
  config.config = {
    controls: [
      {
        key: 'protection_totp',
        env: 'PROTECTION_TOTP',
        value: 'admins',
        config: 'admins',
        pinned: true,
      },
    ],
    limits: [],
  } as unknown as AdminConfig
  const html = renderToStaticMarkup(<SecuritySection />)
  expect(html).toContain('data-source="pinned"')
  expect(html).toContain('PROTECTION_TOTP')
  expect(html).toContain('id="row-two_factor_remember_days"')
  expect(featureSearchRows().find(r => r.id === 'protection_totp')?.section).toBe('security')
  Object.assign(initial, {
    me: me('root', {
      is_site_admin: true,
      protections: { restricted: true, unmet: [{ key: 'totp', deadline: null }] },
    }),
  })
  const repair = renderToStaticMarkup(<SecuritySection />)
  expect(repair).toContain('id="row-protection_totp"')
  expect(repair).toContain('id="row-protection_backup_phrase_grace_hours"')
  expect(repair).not.toContain('id="row-two_factor"')
  expect(repair).not.toContain('id="row-password_change"')
})
