import { smallSectionControls } from './helpers/control_markup'
import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import AdminRoot from '../../components/admin/admin_page'
import { CAP_NOTE } from '../../components/admin/config'
import { useConfigStore } from '../../components/admin/config_state'
import { useStore } from '../store'
import type { AdminConfig, ConfigControl } from '../types'
import type { AdminSection } from '../view'
import { me } from './fixtures'

const initial = useStore.getInitialState()
const saved = { ...initial }
const configInitial = useConfigStore.getInitialState()

afterEach(() => {
  Object.assign(initial, saved)
  configInitial.config = null
  configInitial.trouble = null
})

const control = (key: string, env: string, over: Partial<ConfigControl> = {}): ConfigControl =>
  ({
    key,
    env,
    value: 'on',
    config: null,
    pinned: false,
    ...over,
  }) as ConfigControl

const config = {
  controls: [
    control('p2p', 'FEATURE_P2P', { config: 'on', pinned: true }),
    control('guests_enabled', 'GUESTS_ENABLED', { config: 'on' }),
    control('registration', 'AUTH_REGISTRATION', { value: 'open', config: 'closed' }),
    control('widgets', 'WIDGETS'),
    control('upload_expiry_max_days', 'UPLOAD_EXPIRY_MAX_DAYS', { value: '0' }),
    control('server_creators', 'SERVER_CREATORS', { value: 'alice,lobby:Staff' }),
    control('report_forms', 'REPORT_FORMS_FILE', {
      value: 'rev 2, 5 categories',
      config: 'rev 1, 4 categories',
    }),
  ],
  limits: [
    { env: 'UPLOAD_MAX_MIB', value: 50, default: 25, range: '1-10240' },
    { env: 'LOOKUP_SEARCH_PER_MINUTE', value: 30, default: 30, range: '1-1000' },
    { env: 'RARE_REQUESTS_PER_HOUR', value: 20, default: 20, range: '0-10000' },
    { env: 'REPORT_FEEDBACK_PER_WEEK', value: 10, default: 10, range: '0-100000' },
  ],
} as unknown as AdminConfig

const page = (section: AdminSection, loaded: AdminConfig | null = config) => {
  Object.assign(initial, {
    token: 'tok',
    me: me('root', { is_site_admin: true }),
    adminPage: { section, item: null, row: null },
    settings: { ...saved.settings, p2p: true, guests_enabled: true, widgets: true },
  })
  configInitial.config = loaded
  return renderToStaticMarkup(<AdminRoot />)
}

// The markup of one row of the Features section.
const row = (html: string, key: string) => {
  const from = html.indexOf(`id="row-${key}"`)
  const to = html.indexOf('id="row-', from + 1)
  return html.slice(from, to === -1 ? undefined : to)
}

test('a pinned row is locked and names its setting in the server config', () => {
  const p2p = row(page('features'), 'p2p')
  expect(p2p).toContain('data-source="pinned"')
  expect(p2p).toContain('Set in the server config (<code class="font-mono">FEATURE_P2P</code>)')
  expect(/<button(?=[^>]*role="switch")(?=[^>]*disabled="")/.test(p2p)).toBe(true)
  expect(p2p).not.toContain('Use it')
})

test('file locks show the path, last apply, bindings, errors and available actions', () => {
  const file = {
    path: '/etc/rchat/site.toml',
    applied_at: 1_800_000_000,
    applied_by: 'copy-7',
    warnings: ['Missing server key'],
    errors: ['Unknown profile'],
    locked: { settings: 1, profiles: 2, codes: 3, accounts: 4 },
    bindings: [{ username: 'alice', uid: 418, created_at: 1_700_000_000 }],
  }
  const document: AdminConfig = {
    ...config,
    file,
    controls: [control('p2p', 'FEATURE_P2P', { source: 'file', config: 'off' })],
    limits: [
      {
        env: 'UPLOAD_MAX_MIB',
        value: 50,
        default: 25,
        range: '1-512',
        profiles: [{ profile: 'Class', value: 10 }],
      },
    ],
  }
  const feature = row(page('features', document), 'p2p')
  expect(feature).toContain('data-source="file"')
  expect(feature).toContain(file.path)
  expect(/<button(?=[^>]*role="switch")(?=[^>]*disabled="")/.test(feature)).toBe(true)
  expect(feature).not.toContain('Use it')
  const html = page('config', document)
  for (const text of [
    file.path,
    'copy-7',
    'Missing server key',
    'Unknown profile',
    'UID 418',
    'Locked settings 1',
    'Class · 10',
    'Reload config file',
    'Export TOML',
    'Include accounts',
  ])
    expect(html).toContain(text)
  expect(smallSectionControls(html)).toEqual([])
  const missing = page('config', { ...document, file: { ...file, path: null } })
  expect(missing).not.toContain('Reload config file')
  expect(missing).toContain('Export TOML')
  expect(missing).toContain('Locked settings 1')
})

test('a row whose value is the config value says so', () => {
  const guests = row(page('features'), 'guests_enabled')
  expect(guests).toContain('data-source="same"')
  expect(guests).toContain('From server config')
  expect(/<button[^>]*role="switch"[^>]*disabled=""/.test(guests)).toBe(false)
})

test('a row that differs from the config says what the config says and offers it', () => {
  const sign = row(page('features'), 'registration')
  expect(sign).toContain('data-source="differs"')
  expect(sign).toContain('Server config says Closed.')
  expect(sign).toContain('Use it')
})

test('a row the config does not set, or a page without the config view, shows no source', () => {
  expect(row(page('features'), 'widgets')).not.toContain('data-source')
  expect(page('features', null)).not.toContain('data-source')
})

test('the config section lists every control with its source, and the limits read-only', () => {
  const html = page('config')
  for (const c of config.controls) {
    expect(html).toContain(`id="row-config-${c.key}"`)
    expect(html).toContain(c.env)
  }
  expect(html).toContain('1 pinned, 2 differ')
  expect(html).toContain('Use server config for all')
  expect(html).toContain('Restart to change')
  for (const l of config.limits) expect(html).toContain(`id="row-limit-${l.env}"`)
  expect(html).toContain('Default 25')
  expect(html).toContain('Range 1-10240')
  expect(html).toContain(CAP_NOTE)
  expect(/class="[^"]*streamer[^"]*">alice,lobby:Staff/.test(html)).toBe(true)
  const forms = html.slice(html.indexOf('id="row-config-report_forms"'))
  expect(forms.slice(0, forms.indexOf('id="row-', 1))).not.toContain('Use server config')
  expect(page('config', null)).toContain('Loading')
})

test('the config section and the source lines are 44 px high on touch screens', () => {
  expect(page('config')).toContain('Use server config</button>')
  expect(smallSectionControls(page('config'))).toEqual([])
  expect(page('features')).toContain('Use it')
  expect(smallSectionControls(page('features'))).toEqual([])
})

test('config values and check labels have their own line in narrow panes', () => {
  const setting = row(page('config'), 'config-server_creators')
  expect(setting).toContain('grow basis-48')
  expect(setting).not.toContain('min-w-48')
  expect(setting).toMatch(/<dl class="[^"]*grid-cols-1 sm:grid-cols-2/)
  const checks = row(page('features'), 'profanity_targets')
  expect(checks).toContain('grid-cols-1 sm:grid-cols-2')
  expect(checks).toContain('Profile descriptions')
})

test('feature inputs can wrap separately from their units and actions', () => {
  const html = page('features')
  for (const key of ['upload_expiry_max_days', 'push_services', 'server_creators']) {
    const setting = row(html, key)
    expect(setting).toMatch(/<(?:span|div|form) class="[^"]*flex-wrap[^"]*"><input\b/)
    expect(setting).toContain('type="submit"')
  }
  for (const key of ['default_servers', 'p2p_all']) {
    const button = row(html, key).match(/<button\b[^>]*>/)?.[0]
    expect(button).toContain('wrap-anywhere')
    expect(button).not.toContain('shrink-0')
  }
})

test('the overview links to the config with its summary', () => {
  const html = page('overview')
  expect(html).toContain('Server config')
  expect(html).toContain('1 pinned, 2 differ')
  expect(page('overview', null)).not.toContain('Server config')
})

test('the config section says so when the view could not be loaded or the instance has none', () => {
  configInitial.trouble = { error: new Error('down') }
  const refused = page('config', null)
  expect(refused).toContain('Could not load the server config.')
  expect(refused).toContain('Try again')
  expect(page('features', null)).toContain('Could not load the server config.')
  configInitial.trouble = { absent: true }
  expect(page('config', null)).toContain('The server config is not shown here.')
  expect(page('features', null)).not.toContain('server config.')
  configInitial.trouble = null
  expect(page('config', null)).toContain('Loading the server config')
  expect(page('config')).toContain('FEATURE_P2P')
})
