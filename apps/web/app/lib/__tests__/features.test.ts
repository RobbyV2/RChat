import { describe, expect, test } from 'bun:test'
import {
  FEATURE_KEYS,
  accountPrompt,
  createP2pGate,
  passwordSignup,
  siteSettings,
} from '../features'
import type { SiteSettings } from '../types'

const older = {
  profanity_filter: true,
  profanity_targets: {
    messages: true,
    links: true,
    usernames: true,
    server_names: true,
    channel_names: true,
    role_names: true,
    file_names: true,
    bios: true,
    channel_topics: true,
    category_names: true,
  },
  asset_previews: true,
  asset_uploads: true,
  guests_enabled: true,
} as SiteSettings

const SWITCHES = [
  'server_reports',
  'instance_reports',
  'widgets',
  'widget_chat',
  'guest_chat_enabled',
  'guest_voice_enabled',
  'widget_read_links',
  'widget_bridge',
  'e2ee',
  'e2ee_compliance',
  'backup_phrase',
  'two_factor',
  'oauth_provider',
  'application_admin_scope',
  'application_encrypted_access',
  'application_metadata_documents',
  'personal_tokens',
  'personal_tokens_never_expire',
  'p2p_backup',
  'p2p_listings',
  'display_names',
  'onboarding',
  'password_login',
  'sfu',
  'p2p',
  'client_other_instances',
  'fed',
  'fed_allowlist',
  'fed_invites',
  'fed_profiles',
  'fed_reports',
  'fed_directory',
  'server_profiles',
  'docs',
  'scheduled_messages',
  'interactive_docs',
  'member_lists',
  'profile_pictures',
  'animated_profile_pictures',
  'gifs',
  'custom_embeds',
  'vanity_links',
  'threads',
  'dm_threads',
  'replies',
  'forwarding',
  'following',
  'server_onboarding',
  'automations',
  'workspace_apps',
  'app_links',
  'room_events',
  'reminders',
  'fun_effects',
  'device_move',
  'pow',
  'pow_pages',
  'reactions',
  'pins',
  'polls',
  'mention_everyone',
  'edits',
  'typing',
  'video',
  'screen_share',
  'push',
  'message_search',
  'guests_enabled',
  'public_reading',
  'server_search',
  'friend_requests',
  'asset_uploads',
  'p2p_attachments',
  'asset_previews',
  'bulk',
  'outgoing_webhooks',
  'incoming_webhooks',
  'calls',
  'apps_remote',
  'profile_posts',
  'guest_posts',
  'public_posts',
  'post_media',
  'post_rss',
  'post_follows',
  'post_replies',
  'post_boosts',
  'post_favorites',
  'social_feed',
  'social_ranking',
  'recommendations',
  'activitypub',
  'post_video',
  'post_audio',
  'post_tags',
  'post_search',
  'post_polls',
  'post_notices',
  'post_bookmarks',
]

describe('feature switches', () => {
  test('older servers keep what they had and lack the rest', () => {
    const s = siteSettings(older)
    expect(s.p2p).toBe(true)
    expect(s.password_login).toBe(true)
    expect(s.registration).toBe('open')
    expect(s.p2p_attachments).toBe(true)
    expect(s.client_other_instances).toBe(true)
    expect(s.interactive_docs).toBe(true)
    expect(s.member_lists).toBe(true)
    const kept = [
      'custom_embeds',
      'threads',
      'dm_threads',
      'replies',
      'forwarding',
      'reactions',
      'pins',
      'polls',
      'mention_everyone',
      'edits',
      'typing',
      'video',
      'screen_share',
      'message_search',
      'p2p',
      'password_login',
      'client_other_instances',
      'interactive_docs',
      'member_lists',
      'guests_enabled',
      'public_reading',
      'server_search',
      'friend_requests',
      'asset_uploads',
      'p2p_attachments',
      'asset_previews',
      'incoming_webhooks',
      'calls',
      'following',
      'fun_effects',
      'profile_posts',
      'guest_posts',
      'public_posts',
      'post_media',
      'post_rss',
      'post_follows',
      'social_feed',
    ]
    for (const key of SWITCHES.filter(k => !kept.includes(k)))
      expect([key, s[key as keyof SiteSettings]]).toEqual([key, false])
    expect(passwordSignup(s)).toBe(true)
  })

  test('application access to encrypted chats needs an explicit opt-in', () => {
    const read = (value: unknown) =>
      siteSettings({
        ...older,
        application_encrypted_access: value,
      } as SiteSettings).application_encrypted_access
    expect([read(undefined), read('on'), read(1), read(false), read(true)]).toEqual([
      false,
      false,
      false,
      false,
      true,
    ])
  })

  test('the switches are read as sent, and bad values fall back', () => {
    const sent = { ...older, p2p: false, e2ee: true, registration: 'sso' } as SiteSettings
    const s = siteSettings(sent)
    expect([s.p2p, s.e2ee, s.registration]).toEqual([false, true, 'sso'])
    const odd = siteSettings({
      ...older,
      p2p: 'no',
      widgets: 1,
      registration: 'invite',
    } as unknown as SiteSettings)
    expect([odd.p2p, odd.widgets, odd.registration]).toEqual([true, false, 'closed'])
    expect(
      siteSettings({ ...older, registration: 5 } as unknown as SiteSettings).registration
    ).toBe('open')
    const key = (sent: unknown) =>
      siteSettings({ ...older, e2ee_compliance_key: sent } as unknown as SiteSettings)
        .e2ee_compliance_key
    expect(siteSettings(older).e2ee_compliance_key).toBeNull()
    expect([key('pk'), key(''), key(5), key(null)]).toEqual(['pk', null, null, null])
  })

  test('joining reads as an older instance when it is missing', () => {
    expect(siteSettings(older).server_joining).toBe('everyone')
    const sent = siteSettings({ ...older, server_joining: 'invites' } as SiteSettings)
    expect(sent.server_joining).toBe('invites')
    const odd = siteSettings({ ...older, server_joining: 'members' } as unknown as SiteSettings)
    expect(odd.server_joining).toBe('nobody')
  })

  test('profile settings: none before the setting, only narrowing before the choices', () => {
    const before = siteSettings(older)
    expect([before.profile_visibility, before.profile_choices]).toEqual([undefined, undefined])
    const narrowing = siteSettings({ ...older, profile_visibility: 'shared' } as SiteSettings)
    expect([narrowing.profile_visibility, narrowing.profile_choices]).toEqual([
      'shared',
      'narrower',
    ])
    const sent = siteSettings({
      ...older,
      profile_visibility: 'public_servers',
      profile_choices: 'any',
    } as SiteSettings)
    expect([sent.profile_visibility, sent.profile_choices]).toEqual(['public_servers', 'any'])
    const odd = siteSettings({
      ...older,
      profile_visibility: 'friends',
      profile_choices: 'wider',
    } as unknown as SiteSettings)
    expect([odd.profile_visibility, odd.profile_choices]).toEqual(['shared', 'site'])
  })

  test('public reading reads as on when it is missing', () => {
    expect(siteSettings(older).public_reading).toBe(true)
    const off = siteSettings({ ...older, public_reading: false } as SiteSettings)
    expect(off.public_reading).toBe(false)
    const odd = siteSettings({ ...older, public_reading: 'no' } as unknown as SiteSettings)
    expect(odd.public_reading).toBe(true)
  })

  test('temporary password settings read strictly when missing or unknown', () => {
    const before = siteSettings(older)
    expect([before.password_change, before.temp_password_hours]).toEqual(['required', 72])
    const sent = siteSettings({
      ...older,
      password_change: 'encouraged',
      temp_password_hours: 0,
    } as SiteSettings)
    expect([sent.password_change, sent.temp_password_hours]).toEqual(['encouraged', 0])
    const odd = siteSettings({
      ...older,
      password_change: 'optional',
      temp_password_hours: -4,
    } as unknown as SiteSettings)
    expect([odd.password_change, odd.temp_password_hours]).toEqual(['required', 72])
  })

  test('an older instance has every newer control at its open value', () => {
    const s = siteSettings(older)
    expect([s.server_creation, s.dm_creation]).toEqual(['everyone', 'everyone'])
    expect([s.server_search, s.friend_requests, s.calls, s.incoming_webhooks]).toEqual([
      true,
      true,
      true,
      true,
    ])
    const sent = siteSettings({
      ...older,
      server_creation: 'some',
      dm_creation: 'friends',
      server_search: false,
      friend_requests: false,
      calls: false,
      incoming_webhooks: false,
    } as SiteSettings)
    expect([sent.server_creation, sent.dm_creation]).toEqual(['some', 'friends'])
    expect([sent.server_search, sent.friend_requests, sent.calls, sent.incoming_webhooks]).toEqual([
      false,
      false,
      false,
      false,
    ])
    const odd = siteSettings({
      ...older,
      server_creation: 'staff',
      dm_creation: 'mutuals',
    } as unknown as SiteSettings)
    expect([odd.server_creation, odd.dm_creation]).toEqual(['nobody', 'nobody'])
  })

  test('other instances stay allowed unless the instance turns them off', () => {
    expect(siteSettings(older).client_other_instances).toBe(true)
    const off = siteSettings({ ...older, client_other_instances: false } as SiteSettings)
    expect(off.client_other_instances).toBe(false)
    const odd = siteSettings({ ...older, client_other_instances: 0 } as unknown as SiteSettings)
    expect(odd.client_other_instances).toBe(true)
  })

  test('password sign-up needs open registration and password sign-in', () => {
    const s = siteSettings(older)
    expect(passwordSignup({ ...s, registration: 'open', password_login: true })).toBe(true)
    expect(passwordSignup({ ...s, registration: 'sso' })).toBe(false)
    expect(passwordSignup({ ...s, registration: 'closed' })).toBe(false)
    expect(passwordSignup({ ...s, password_login: false })).toBe(false)
  })

  test('guests are asked to log in once password sign-up is off', () => {
    const s = siteSettings(older)
    expect(accountPrompt(s)).toBe('Create an account')
    expect(accountPrompt({ ...s, registration: 'sso' })).toBe('Log in')
    expect(accountPrompt({ ...s, registration: 'closed' })).toBe('Log in')
    expect(accountPrompt({ ...s, password_login: false })).toBe('Log in')
  })

  test('the feature keys are the switches', () => {
    const switches: string[] = [...FEATURE_KEYS]
    expect(switches.sort()).toEqual([...SWITCHES].sort())
  })
})

describe('P2P gate', () => {
  const gate = () => {
    const opened: (string | null)[] = []
    return { opened, g: createP2pGate(u => opened.push(u)) }
  }
  const on = (p2p: boolean) => siteSettings({ ...older, p2p } as SiteSettings)

  test('P2P waits for the instance settings', () => {
    const { opened, g } = gate()
    g.account('bob')
    expect(opened).toEqual([null])
    g.settings(on(true))
    expect(opened).toEqual([null, 'bob'])
  })

  test('turning P2P off stops it, and on starts it again', () => {
    const { opened, g } = gate()
    g.settings(on(true))
    g.account('bob')
    g.settings(on(false))
    g.settings(on(false))
    g.settings(on(true))
    expect(opened).toEqual([null, 'bob', null, 'bob'])
  })

  test('other settings changes leave P2P alone', () => {
    const { opened, g } = gate()
    g.settings(on(true))
    g.account('bob')
    g.settings({ ...on(true), guests_enabled: false })
    expect(opened).toEqual([null, 'bob'])
  })

  test('signing out stops P2P whatever the switch says', () => {
    const { opened, g } = gate()
    g.settings(on(true))
    g.account('bob')
    g.account(null)
    g.settings(on(false))
    g.settings(on(true))
    expect(opened).toEqual([null, 'bob', null, null, null])
  })
})
