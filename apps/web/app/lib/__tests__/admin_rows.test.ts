import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import {
  ADMIN_GROUPS,
  ADMIN_ROWS,
  adminRow,
  featureSearchRows,
  groupRows,
  registrationOptions,
  rowsUnder,
} from '../admin_rows'
import { BRAND_ROWS } from '../admin_brand'
import { POW_ROWS, powRow } from '../admin_pow'
import { patchFor } from '../admin_config'
import { searchRows } from '../settings_search'
import type { SiteSettings } from '../types'

// Every key of the site settings, so a new one fails the type check until it is listed here.
const SETTINGS: Record<keyof SiteSettings, true> = {
  profanity_filter: true,
  profanity_targets: true,
  profanity_strict_file_names: true,
  asset_previews: true,
  asset_uploads: true,
  p2p_attachments: true,
  guests_enabled: true,
  session_addresses: true,
  vanity_links: true,
  guest_chat_enabled: true,
  guest_voice_enabled: true,
  profile_posts: true,
  guest_posts: true,
  public_posts: true,
  post_media: true,
  post_rss: true,
  post_follows: true,
  post_replies: true,
  post_boosts: true,
  post_favorites: true,
  social_feed: true,
  social_ranking: true,
  recommendations: true,
  activitypub: true,
  post_video: true,
  post_audio: true,
  post_tags: true,
  post_search: true,
  post_polls: true,
  post_notices: true,
  post_bookmarks: true,
  outgoing_webhooks: true,
  server_reports: true,
  instance_reports: true,
  widgets: true,
  widget_chat: true,
  widget_read_links: true,
  widget_bridge: true,
  e2ee: true,
  e2ee_compliance: true,
  e2ee_compliance_key: true,
  backup_phrase: true,
  two_factor: true,
  oauth_provider: true,
  application_admin_scope: true,
  application_encrypted_access: true,
  application_metadata_documents: true,
  application_registration: true,
  device_sign_in: true,
  proxy_apps: true,
  personal_tokens: true,
  personal_tokens_never_expire: true,
  two_factor_remember_days: true,
  protection_totp: true,
  protection_totp_grace_hours: true,
  protection_backup_phrase: true,
  protection_backup_phrase_grace_hours: true,
  p2p_backup: true,
  p2p_listings: true,
  display_names: true,
  onboarding: true,
  password_login: true,
  sfu: true,
  p2p: true,
  client_other_instances: true,
  server_profiles: true,
  docs: true,
  scheduled_messages: true,
  bulk: true,
  server_onboarding: true,
  automations: true,
  room_events: true,
  workspace_apps: true,
  app_links: true,
  reminders: true,
  fun_effects: true,
  device_move: true,
  pow: true,
  pow_who: true,
  pow_signin: true,
  pow_pages: true,
  interactive_docs: true,
  member_lists: true,
  profile_pictures: true,
  animated_profile_pictures: true,
  gifs: true,
  custom_embeds: true,
  threads: true,
  dm_threads: true,
  replies: true,
  forwarding: true,
  reactions: true,
  pins: true,
  polls: true,
  mention_everyone: true,
  edits: true,
  typing: true,
  video: true,
  screen_share: true,
  message_search: true,
  registration: true,
  upload_expiry_max_days: true,
  server_joining: true,
  fed: true,
  fed_allowlist: true,
  fed_invites: true,
  fed_profiles: true,
  fed_reports: true,
  fed_directory: true,
  fed_servers_in: true,
  fed_servers_out: true,
  fed_servers_hold: true,
  public_reading: true,
  profile_visibility: true,
  profile_choices: true,
  password_change: true,
  temp_password_hours: true,
  server_creation: true,
  server_search: true,
  dm_creation: true,
  friend_requests: true,
  calls: true,
  incoming_webhooks: true,
  guest_servers: true,
  builtin_server: true,
  encryption_required: true,
  encryption_ready: true,
}

// Settings the server works out from others, that their own page sets, or that a service
// registers: no settings row sets them.
const DERIVED = [
  'guest_servers',
  'builtin_server',
  'encryption_required',
  'encryption_ready',
  'e2ee_compliance_key',
]

// The env names of the settings the admin page also changes, from the settings registry.
const registry = JSON.parse(
  readFileSync(
    fileURLToPath(new URL('../../../../../assets/settings.json', import.meta.url)),
    'utf8'
  )
) as { settings: { env: string; scope: string }[] }
const marked = registry.settings.filter(s => s.scope === 'live').map(s => s.env)

test('every site setting has a row', () => {
  const keys = [...ADMIN_ROWS, ...POW_ROWS].map(r => r.key)
  for (const key of Object.keys(SETTINGS)) {
    if (DERIVED.includes(key)) expect(keys).not.toContain(key)
    else expect(keys).toContain(key)
  }
})

test('every setting the server config marks for the admin page has a row', () => {
  const envs = [...ADMIN_ROWS, ...BRAND_ROWS, ...POW_ROWS].map(r => r.env)
  for (const env of marked) expect(envs).toContain(env)
})

test('the proof of work rows are their own section', () => {
  const features = ADMIN_ROWS.map(r => r.key)
  for (const row of POW_ROWS) expect(features).not.toContain(row.key)
  expect(features).toContain('pow')
  expect(features).toContain('pow_pages')
  const who = powRow('pow_who')
  expect(who?.kind === 'choice' && who.options.map(o => o.value)).toEqual([
    'both',
    'guests',
    'accounts',
    'none',
  ])
  const max = powRow('pow_work_max')
  expect(max?.kind === 'number' && [max.min, max.max]).toEqual([4096, 1099511627776])
})

test('a control is a feature or a part of the brand, never both', () => {
  const features = ADMIN_ROWS.map(r => r.key)
  for (const row of BRAND_ROWS) {
    expect(features).not.toContain(row.key)
    expect(marked).toContain(row.env)
  }
  const keys = BRAND_ROWS.map(r => r.key)
  expect(new Set(keys).size).toBe(keys.length)
})

test('the page sets every control the way its row says', () => {
  for (const row of ADMIN_ROWS) {
    const patch = patchFor(row.key, row.kind === 'number' ? '7' : 'x')
    const value = (patch as Record<string, unknown> | null)?.[row.key]
    switch (row.kind) {
      case 'names':
        expect(value).toEqual(['x'])
        break
      case 'link':
        if (row.to === 'networks' || row.to === 'storage') {
          expect(patch).toBeNull()
          expect(featureSearchRows().find(r => r.id === row.key)?.section).toBe(row.to)
          if (row.to === 'storage') {
            expect([
              'storage_placement',
              'filecoin',
              'filecoin_min_mib',
              'filecoin_spend_cap_month',
            ]).toContain(row.key)
          } else expect(row.key).toMatch(/^mesh($|_)/)
        } else if (row.to === 'profiles') {
          expect(patch).toBeNull()
          expect(['sso_group_profiles', 'sso_unmatched']).toContain(row.key)
          expect(featureSearchRows().find(r => r.id === row.key)?.section).toBe('profiles')
        } else {
          expect(row.key).toBe('default_servers')
          expect(value).toEqual(['x'])
        }
        break
      case 'number':
        expect(value).toBe(7)
        break
      case 'info':
        expect(patch).toBeNull()
        break
      case 'targets':
        expect(Object.keys(patch ?? {})).toEqual(['profanity_targets'])
        break
      case 'switch':
        expect(patchFor(row.key, 'on')).toEqual({ [row.key]: true } as never)
        break
      case 'choice':
        expect(value).toBe('x')
        break
    }
  }
})

test('rows are unique and each names a setting of the server config that the page can change', () => {
  const keys = ADMIN_ROWS.map(r => r.key)
  expect(new Set(keys).size).toBe(keys.length)
  const envs = ADMIN_ROWS.map(r => r.env)
  expect(new Set(envs).size).toBe(envs.length)
  expect(marked.length).toBeGreaterThan(20)
  for (const env of envs) expect(marked).toContain(env)
})

test('every row has a label and plain lines', () => {
  for (const row of ADMIN_ROWS) {
    const lines = [
      row.line,
      ...(row.kind === 'switch' && row.off ? [row.off] : []),
      ...(row.kind === 'choice' ? row.options.flatMap(o => (o.line ? [o.line] : [])) : []),
      ...(row.kind === 'choice' && row.note ? [row.note] : []),
    ]
    const text = [row.label, ...lines].join(' ')
    expect(row.label.length).toBeGreaterThan(0)
    expect(/[—–]/.test(text)).toBe(false)
    expect(/rchat/i.test(text)).toBe(false)
    expect(text).not.toContain('\n')
    for (const line of lines) expect(line.endsWith('.')).toBe(true)
  }
})

test('every row is in a group, alone or under a row of the same group', () => {
  const shown = ADMIN_GROUPS.flatMap(g => groupRows(g).flatMap(r => [r, ...rowsUnder(r.key)]))
  expect(shown.map(r => r.key).sort()).toEqual(ADMIN_ROWS.map(r => r.key).sort())
  for (const row of ADMIN_ROWS) if (row.under) expect(adminRow(row.under)?.group).toBe(row.group)
  expect(groupRows('Accounts')[0].key).toBe('registration')
})

test('who can see profiles reads from the widest choice to the default one', () => {
  const row = adminRow('profile_visibility')
  if (row?.kind !== 'choice') throw new Error('profile_visibility is a choice')
  expect(row.options).toEqual([
    {
      value: 'everyone',
      label: 'Everyone',
      line: 'Anyone who can use the app here sees every profile.',
    },
    {
      value: 'public_servers',
      label: 'People in public servers',
      line: 'Profiles of people in a public server are open to all. Others show only to people who share a server with them.',
    },
    {
      value: 'shared',
      label: 'People who share a server',
      line: 'A profile shows only to people who share a server, a DM or a friendship with that person.',
    },
  ])
  expect(row.note).toBe(
    'Names next to messages and in member lists always show where people can read them.'
  )
})

test('a choice row lists every value the setting can take', () => {
  const values = (key: string) => {
    const row = adminRow(key)
    return row?.kind === 'choice' ? row.options.map(o => o.value) : []
  }
  expect(values('registration')).toEqual(['open', 'codes', 'sso', 'closed'])
  expect(values('server_joining')).toEqual(['everyone', 'invites', 'nobody'])
  for (const key of ['fed_servers_in', 'fed_servers_out', 'fed_servers_hold'])
    expect(values(key)).toEqual(['off', 'listed', 'any'])
  expect(values('profile_visibility').sort()).toEqual(['everyone', 'public_servers', 'shared'])
  expect(values('profile_choices')).toEqual(['any', 'narrower', 'site'])
  expect(values('server_creation')).toEqual(['everyone', 'nobody', 'some'])
  expect(values('dm_creation')).toEqual(['everyone', 'friends', 'nobody'])
})

test('sign-on only is offered when a provider is available or the site has it selected', () => {
  expect(registrationOptions('open', true).map(o => o.value)).toContain('sso')
  expect(registrationOptions('open').map(o => o.value)).toEqual(['open', 'codes', 'closed'])
  expect(registrationOptions('closed').map(o => o.value)).toEqual(['open', 'codes', 'closed'])
  const stored = registrationOptions('sso')
  expect(stored.map(o => o.value)).toEqual(['open', 'codes', 'sso', 'closed'])
  expect(stored[2].line).toBe('No sign-in provider is set up, so nobody can sign up.')
})

test('search finds rows by label, line, group, option and env name', () => {
  const sections = [{ id: 'features', label: 'Features', rows: featureSearchRows() }]
  const ids = (q: string) => searchRows(sections, q).map(h => h.row.id)
  expect(ids('join')[0]).toBe('server_joining')
  expect(ids('FEATURE_P2P')).toContain('p2p')
  expect(ids('FEATURE_ROOM_EVENTS')).toContain('room_events')
  expect(ids('FEATURE_FED_SERVERS_HOLD')).toContain('fed_servers_hold')
  expect(ids('sign-on').sort()).toEqual(['registration', 'sso_group_profiles', 'sso_unmatched'])
  expect(ids('widgets').slice(0, 1)).toEqual(['widgets'])
  expect(ids('safety')).toContain('profanity_filter')
  expect(searchRows(sections, 'guests')[0].trail).toEqual(['Features', 'Accounts', 'Guests'])
  expect(featureSearchRows().find(r => r.id === 'default_servers')?.section).toBe('servers')
  expect(ids('SERVER_CREATORS')).toEqual(['server_creators'])
})
