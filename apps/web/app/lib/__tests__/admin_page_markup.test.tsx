import { smallSectionControls } from './helpers/control_markup'
import { afterEach, beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AppRouterContext } from 'next/dist/shared/lib/app-router-context.shared-runtime'
import type { AppRouterInstance } from 'next/dist/shared/lib/app-router-context.shared-runtime'
import AdminRoot from '../../components/admin/admin_page'
import { useConfigStore } from '../../components/admin/config_state'
import { AdminHost } from '../../components/admin/admin_host'
import { AccountRows } from '../../components/admin/users'
import { ServerRail } from '../../components/server_rail'
import { securityControl } from '../admin/security'
import { ADMIN_ROWS, applicationControl, featureSearchRows } from '../admin_rows'
import { paletteCtx } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { paletteCommands } from '../actions/palette'
import { actionById } from '../actions/registry'
import { rowAnchor } from '../settings_page'
import { useStore } from '../store'
import type { AdminPlace } from '../store_types'
import type { AdminConfig, AdminOverview, InstanceInfo } from '../types'
import { ADMIN_SECTIONS } from '../view'
import { me, user } from './fixtures'
import { pagesOf } from './helpers/loads'
import { Secret } from '../secret'

const initial = useStore.getInitialState()
const saved = { ...initial }

beforeAll(registerAppActions)

afterEach(() => {
  Object.assign(initial, saved)
  useStore.setState({ ...saved })
})

const place = (section: AdminPlace['section'], item: string | null = null): AdminPlace => ({
  section,
  item,
  row: null,
})

const page = (adminPage: AdminPlace | null, admin = true, part: Partial<typeof initial> = {}) => {
  Object.assign(initial, {
    token: 'tok',
    me: me('root', { is_site_admin: admin }),
    adminPage,
    ...part,
  })
  return renderToStaticMarkup(<AdminRoot />)
}

test('the page lists every section and shows the open one', () => {
  const html = page(place('features'))
  expect(html).toContain('Site administration')
  for (const label of [
    'Overview',
    'Features',
    'Users',
    'Registration codes',
    'Access profiles',
    'Site admins',
    'Security',
    'Proof of work',
    'Servers',
    'Other instances',
    'Applications',
    'Audit log',
    'Reports',
    'Config',
    'Encryption',
    'Danger zone',
  ])
    expect(html).toContain(`>${label}</span>`)
  expect(html.match(/aria-current="page"/g)).toHaveLength(1)
  expect(html).toContain('data-screen="section"')
  expect(page(place(null))).toContain('data-screen="list"')
  expect(page(null)).toBe('')
})

test('every section renders', () => {
  for (const section of ADMIN_SECTIONS) expect(page(place(section)).length).toBeGreaterThan(500)
})

test('each administration control has one anchor in its own section', () => {
  const config = useConfigStore.getInitialState()
  const before = config.config
  let html: string
  try {
    expect(page(place('features'))).not.toContain('id="row-sso_group_profiles"')
    config.config = { controls: [], limits: [], sso_rules_enabled: true } as unknown as AdminConfig
    html = page(place('features'))
    expect(html).toContain('Show in Access profiles')
  } finally {
    config.config = before
  }
  const security = page(place('security'))
  const applications = page(place('applications'))
  expect(applications).toContain('Search by application name or client ID')
  const sections = { features: html, security, applications }
  for (const row of ADMIN_ROWS) {
    const anchor = `id="${rowAnchor(row.key)}"`
    const section = applicationControl(row)
      ? 'applications'
      : securityControl(row)
        ? 'security'
        : 'features'
    for (const [key, markup] of Object.entries(sections)) {
      expect(markup.includes(anchor)).toBe(section === key)
    }
    if (applicationControl(row))
      expect(featureSearchRows().find(item => item.id === row.key)?.section).toBe('applications')
  }
  expect(html.indexOf('id="row-registration"')).toBeLessThan(
    html.indexOf('id="row-password_login"')
  )
  expect(html).toContain('Anyone can create an account.')
  expect(html).not.toContain('Sign-on only')
})

test('an off switch says what off means', () => {
  const settings = { ...initial.settings, guests_enabled: false }
  expect(page(place('features'), true, { settings })).toContain(
    'Off: Guests can&#x27;t read anything. Their pages show sign-in.'
  )
  expect(
    page(place('features'), true, { settings: { ...settings, guests_enabled: true } })
  ).not.toContain('Off: Guests')
})

test('the instance protocol needs a public HTTPS address and keeps its settings while off', () => {
  const instance = { public_url: 'https://chat.test:8443' } as InstanceInfo
  const advertised = {
    ...instance,
    fed: { endpoint: instance.public_url + '/fed/', majors: [1], features: ['reports'] },
  }
  const settings = {
    ...initial.settings,
    fed: true,
    fed_reports: true,
    fed_servers_hold: 'listed' as const,
  }
  const buttons = (html: string, key: string) => {
    const row = html.split(`id="${rowAnchor(key)}"`)[1].split('id="row-')[0]
    return row.match(/<button\b[^>]*role="(?:radio|switch)"[^>]*>/g) ?? []
  }
  const missing = page(place('features'), true, { instance, settings })
  expect(missing).toContain('Other instances need a public HTTPS address (PUBLIC_URL).')
  expect(buttons(missing, 'fed')[0]).toContain(' disabled=')
  const off = page(place('features'), true, {
    instance: advertised,
    settings: { ...settings, fed: false },
  })
  expect(buttons(off, 'fed')[0]).not.toContain(' disabled=')
  expect(buttons(off, 'fed_reports')[0]).toContain(' disabled=')
  expect(buttons(off, 'fed_reports')[0]).toContain('aria-checked="true"')
  expect(buttons(off, 'fed_servers_hold').filter(b => b.includes(' disabled='))).toHaveLength(3)
  const on = page(place('features'), true, { instance: advertised, settings })
  expect(on).not.toContain('Other instances need a public HTTPS address (PUBLIC_URL).')
  expect(buttons(on, 'fed_reports')[0]).not.toContain(' disabled=')
  const modes = buttons(on, 'fed_servers_hold')
  expect(modes[1]).toContain('aria-checked="true"')
  expect(modes.some(b => b.includes(' disabled='))).toBe(false)
})

test('who can see profiles ends with what always shows', () => {
  const html = page(place('features'))
  const row = html.slice(html.indexOf('id="row-profile_visibility"'))
  const list = row.indexOf('role="radiogroup"')
  const note = row.indexOf('Names next to messages and in member lists always show')
  expect(list).toBeGreaterThan(0)
  expect(note).toBeGreaterThan(list)
  expect(note).toBeLessThan(row.indexOf('id="row-', 1))
})

test('the controls of every section are 44 px high on touch screens', () => {
  const part = {
    adminOverview: { user_count: 2, server_count: 1 } as AdminOverview,
  }
  for (const section of ADMIN_SECTIONS)
    expect(smallSectionControls(page(place(section), true, part))).toEqual([])
  expect(smallSectionControls(page(place('users', 'bob'), true, part))).toEqual([])
})

test('the rail button that opens the page has a name', () => {
  Object.assign(initial, { token: 'tok', me: me('root', { is_site_admin: true }) })
  const router = { push: () => {}, replace: () => {}, prefetch: () => {} }
  const html = renderToStaticMarkup(
    <AppRouterContext.Provider value={router as unknown as AppRouterInstance}>
      <ServerRail />
    </AppRouterContext.Provider>
  )
  const shield = html.match(/<button[^>]*data-tooltip="Site administration"[^>]*>/)?.[0]
  expect(shield).toContain('aria-label="Site administration"')
})

test('the overview shows sign-up and the counts', () => {
  const html = page(place('overview'), true, {
    adminOverview: {
      user_count: 128,
      server_count: 1,
      relay: { allocations: null, enabled: false, port: null, turn: false },
      temporary_count: 0,
    },
    settings: { ...initial.settings, registration: 'closed' },
  })
  expect(html).toContain('Closed')
  expect(html).toContain('128 accounts')
  expect(html).toContain('1 server<')
})

test('names on the page are marked for streamer mode', () => {
  const users = renderToStaticMarkup(
    <AccountRows
      pages={pagesOf([
        {
          ...user('bob', { display_name: 'Bobby' }),
          uid: 16,
          profile_id: 2,
          profile_name: 'Study group',
          two_factor: 'off',
        },
      ])}
    />
  )
  expect(/class="streamer[^"]*"[^>]*>Bobby/.test(users)).toBe(true)
  expect(users).toContain('#16')
  expect(/class="streamer[^"]*"[^>]*>Study group/.test(users)).toBe(true)
  const one = page(place('users', 'bob'), true, {})
  expect(/<h1 class="[^"]*streamer[^"]*">bob<\/h1>/.test(one)).toBe(true)
})

test('someone who is not the site admin gets nothing, and the page module is not asked for', () => {
  Object.assign(initial, {
    token: 'tok',
    me: me('alice', { is_site_admin: false }),
    adminPage: place('features'),
    activeDialog: { kind: 'ban_confirm', username: 'bob' },
  })
  expect(renderToStaticMarkup(<AdminHost />)).toBe('')
  expect(renderToStaticMarkup(<AdminRoot />)).not.toContain('Ban')
})

test('only the site admin has the palette command that opens the page', () => {
  const siteActions = [
    'admin.fed',
    'admin.codes',
    'admin.code_create',
    'admin.profiles',
    'admin.profile_create',
    'admin.user_check',
    'admin.site_admins',
    'admin.site_admin_add',
    'admin.applications',
    'admin.security',
    'admin.pow',
    'admin.network_check',
    'admin.pow_rotate',
  ]
  const visibleActions = () =>
    paletteCommands(paletteCtx(useStore.getState()))
      .map(r => r.id)
      .filter(id => siteActions.includes(id))
      .sort()
  const open = actionById('open_site_admin')
  expect(open?.scope).toBe('admin')
  const listed = () =>
    paletteCommands(paletteCtx(useStore.getState())).some(r => r.id === 'open_site_admin')
  for (const who of [
    { token: null, me: null, guest: false },
    { token: null, me: null, guest: true },
    { token: Secret.of('tok'), me: me('alice'), guest: false },
  ]) {
    useStore.setState(who)
    expect(listed()).toBe(false)
    expect(visibleActions()).toEqual([])
  }
  useStore.setState({
    token: Secret.of('tok'),
    me: me('root', { is_site_admin: true }),
    guest: false,
  })
  expect(listed()).toBe(true)
  expect(visibleActions()).toEqual(siteActions.sort())
})
