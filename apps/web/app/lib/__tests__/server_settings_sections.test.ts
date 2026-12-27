import { describe, expect, test } from 'bun:test'
import {
  ROOM_SECTION_TEXT,
  SERVER_SECTION_LABELS,
  serverSettingsRows,
  serverSettingsSections,
  type ServerSettingsSection,
} from '../server_settings_sections'
import { FEATURES } from '../features/registry.gen'
import { ALL_PERMS, Perm } from '../types'

const ALL = Object.keys(SERVER_SECTION_LABELS) as ServerSettingsSection[]
const sections = (perms: bigint, builtin = false, profiles = true) =>
  serverSettingsSections({
    perms,
    builtin,
    profiles,
    applications: true,
    workspaceApps: true,
    federation: true,
  })

describe('serverSettingsSections', () => {
  test('the owner sees every section, Invites first', () => {
    expect(sections(ALL_PERMS)).toEqual(ALL)
    expect(sections(ALL_PERMS)[0]).toBe('invites')
  })

  test('the built-in server has no Delete, and its Access needs Manage server', () => {
    expect(sections(ALL_PERMS, true)).toEqual(
      ALL.filter(
        s => s !== 'delete' && s !== 'onboarding' && s !== 'automations' && s !== 'tickets'
      )
    )
    expect(sections(Perm.ManageInvites, true)).toEqual(['invites'])
  })

  test('Server profiles shows only while the site has them on', () => {
    expect(sections(ALL_PERMS, false, false)).not.toContain('profiles')
  })

  test('older instances have no remote membership settings', () => {
    const viewer = { perms: ALL_PERMS, builtin: false, profiles: true, federation: false }
    expect(serverSettingsSections(viewer)).not.toContain('federation')
  })

  test('workspace apps need their own permission and are absent on older sites', () => {
    const viewer = { perms: Perm.ManageApps, builtin: false, profiles: true }
    expect(serverSettingsSections(viewer)).not.toContain('workspace_apps')
    expect(serverSettingsSections({ ...viewer, workspaceApps: true })).toContain('workspace_apps')
    expect(sections(Perm.ManageServer)).not.toContain('workspace_apps')
    expect(sections(Perm.ManageChannels)).not.toContain('workspace_apps')
  })

  test('Automations shows only while the site has them on', () => {
    const viewer = { perms: ALL_PERMS, builtin: false, profiles: true }
    expect(serverSettingsSections(viewer)).toContain('automations')
    expect(serverSettingsSections({ ...viewer, automations: false })).not.toContain('automations')
    expect(serverSettingsSections({ ...viewer, automations: false })).not.toContain('tickets')
  })

  test('only Delete server opens application reviews, while the provider is on', () => {
    const viewer = { perms: Perm.DeleteServer, builtin: false, profiles: true }
    expect(serverSettingsSections(viewer)).not.toContain('applications')
    expect(serverSettingsSections({ ...viewer, applications: true })).toContain('applications')
    expect(
      serverSettingsSections({ ...viewer, applications: true, perms: Perm.ManageServer })
    ).not.toContain('applications')
  })

  test('a member who manages only invites sees Invites and the access it manages', () => {
    expect(sections(Perm.ManageInvites)).toEqual(['invites', 'access'])
  })

  test('a member with no section of their own sees only Invites', () => {
    expect(sections(Perm.DeleteMessages)).toEqual(['invites'])
    expect(sections(Perm.MentionEveryone)).toEqual(['invites'])
  })

  test('each permission opens its own sections', () => {
    const cases: [bigint, ServerSettingsSection[]][] = [
      [
        Perm.ManageServer,
        [
          'invites',
          'overview',
          'preview',
          'widgets',
          'messages',
          'uploads',
          'features',
          'profiles',
          'access',
          'federation',
          'safety',
        ],
      ],
      [Perm.ManageRoles, ['invites', 'roles', 'members']],
      [Perm.ManageChannels, ['invites', 'tickets', 'channels', 'integrations']],
      [Perm.ManageWebhooks, ['invites', 'integrations']],
      [Perm.ManageAdmins, ['invites', 'safety', 'members']],
      [Perm.AssignRoles, ['invites', 'members']],
      [Perm.Kick, ['invites', 'onboarding', 'members']],
      [Perm.ManageAutomations, ['invites', 'onboarding', 'automations', 'tickets']],
      [Perm.BanMembers, ['invites', 'federation', 'members', 'bans']],
      [Perm.TimeoutMembers, ['invites', 'members']],
      [Perm.ViewAuditLog, ['invites', 'audit']],
      [Perm.DeleteServer, ['invites', 'applications', 'delete']],
    ]
    for (const [perm, want] of cases) expect(sections(perm)).toEqual(want)
  })
})

describe('serverSettingsRows', () => {
  const owner = { perms: ALL_PERMS, builtin: false, profiles: true }
  const text = (section: ServerSettingsSection, viewer = owner) =>
    serverSettingsRows(section, viewer)
      .flatMap(r => [r.label, r.line ?? '', ...(r.keywords ?? [])])
      .join(' ')
      .toLowerCase()

  test('each section has a header, and every searchable setting has a distinct anchor', () => {
    const rows = ALL.flatMap(section => serverSettingsRows(section, owner))
    expect(rows.filter(r => r.id === `server_${r.section}`).map(r => r.section)).toEqual(ALL)
    expect(new Set(rows.map(r => r.id)).size).toBe(rows.length)
    const switches = rows.filter(r => r.section === 'features' && r.id !== 'server_features')
    expect(switches.map(r => r.id)).toEqual(
      FEATURES.filter(f => f.server !== null).map(f => `feature_${f.key}`)
    )
    for (const row of rows) expect(row.label.length).toBeGreaterThan(0)
  })

  test('no row offers a server icon, which hosted servers do not have', () => {
    for (const section of ALL) expect(text(section)).not.toContain('icon')
  })

  test('join forms and approval find onboarding on both kinds of server', () => {
    for (const term of ['join applications', 'application form', 'approval', 'waiting list']) {
      expect(text('onboarding')).toContain(term)
      expect(ROOM_SECTION_TEXT.onboarding.keywords).toContain(term)
    }
  })

  test('on the built-in server, Overview has no rename and Access is guest participation', () => {
    const builtin = { ...owner, builtin: true }
    expect(text('overview')).toContain('rename')
    expect(text('overview', builtin)).not.toContain('rename')
    expect(text('access', builtin)).not.toContain('password')
    expect(text('access', builtin)).toContain('guest')
  })

  test('admin finds Members only for viewers who see the admin list', () => {
    expect(text('members')).toContain('admin')
    expect(text('members', { ...owner, perms: Perm.AssignRoles })).not.toContain('admin')
    expect(text('members', { ...owner, perms: Perm.ManageAdmins })).toContain('admin')
  })
})
