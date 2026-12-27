// The sections of a server's settings, which of them a viewer sees, and what search finds in them.

import type { SearchRow } from './settings_search'
import { Perm, hasPerm } from './types'
import { MEMBER_SEARCH_PERMS } from './member_filters'
import { hasBit } from './perms'
import { FEATURES } from './features/registry.gen'

export type ServerSettingsSection =
  | 'invites'
  | 'overview'
  | 'preview'
  | 'widgets'
  | 'messages'
  | 'uploads'
  | 'features'
  | 'profiles'
  | 'access'
  | 'federation'
  | 'safety'
  | 'onboarding'
  | 'automations'
  | 'tickets'
  | 'roles'
  | 'channels'
  | 'members'
  | 'bans'
  | 'integrations'
  | 'applications'
  | 'workspace_apps'
  | 'audit'
  | 'delete'

export const SERVER_SECTION_LABELS: Record<ServerSettingsSection, string> = {
  invites: 'Invites',
  overview: 'Overview',
  preview: 'Preview',
  widgets: 'Widgets',
  messages: 'System messages',
  uploads: 'Uploads',
  features: 'Features',
  profiles: 'Server profiles',
  access: 'Access',
  federation: 'Other instances',
  safety: 'Safety',
  onboarding: 'Onboarding',
  automations: 'Automations',
  tickets: 'Tickets',
  roles: 'Roles',
  channels: 'Channels',
  members: 'Members',
  bans: 'Bans',
  integrations: 'Integrations',
  applications: 'Applications',
  workspace_apps: 'Workspace apps',
  audit: 'Audit log',
  delete: 'Delete server',
}

export interface ServerSettingsViewer {
  // The viewer's permissions in the server.
  perms: bigint
  // The built-in server every instance starts with.
  builtin: boolean
  // The site has server profiles on.
  profiles: boolean
  // The site has server onboarding on.
  onboarding?: boolean
  // The site has automations on.
  automations?: boolean
  applications?: boolean
  workspaceApps?: boolean
  federation?: boolean
  supportsTwoFactor?: boolean
  canRemoveRequirement?: boolean
}

// The sections the viewer sees, in nav order. Invites shows to everyone who can open the settings.
export const serverSettingsSections = ({
  perms,
  builtin,
  profiles,
  onboarding = true,
  automations = true,
  applications = false,
  workspaceApps = false,
  federation = false,
  supportsTwoFactor = true,
  canRemoveRequirement = false,
}: ServerSettingsViewer): ServerSettingsSection[] => {
  const can = (perm: bigint) => hasPerm(perms, perm)
  const manage = can(Perm.ManageServer)
  const shown: Record<ServerSettingsSection, boolean> = {
    invites: perms !== 0n || !canRemoveRequirement,
    safety: supportsTwoFactor && (manage || can(Perm.ManageAdmins) || canRemoveRequirement),
    overview: manage,
    preview: manage,
    widgets: manage,
    messages: manage,
    uploads: manage,
    features: manage,
    profiles: manage && profiles,
    access: manage || (!builtin && can(Perm.ManageInvites)),
    federation: federation && (manage || can(Perm.BanMembers)),
    onboarding: onboarding && !builtin && (can(Perm.ManageAutomations) || can(Perm.Kick)),
    automations: automations && !builtin && can(Perm.ManageAutomations),
    tickets: automations && !builtin && (can(Perm.ManageChannels) || can(Perm.ManageAutomations)),
    roles: can(Perm.ManageRoles),
    channels: can(Perm.ManageChannels),
    members: can(Perm.ManageAdmins) || hasBit(perms, MEMBER_SEARCH_PERMS),
    bans: can(Perm.BanMembers),
    integrations: can(Perm.ManageWebhooks) || can(Perm.ManageChannels),
    applications: applications && can(Perm.DeleteServer),
    workspace_apps: workspaceApps && can(Perm.ManageApps),
    audit: can(Perm.ViewAuditLog),
    delete: !builtin && can(Perm.DeleteServer),
  }
  return (Object.keys(SERVER_SECTION_LABELS) as ServerSettingsSection[]).filter(s => shown[s])
}

type RowText = Omit<SearchRow, 'section' | 'id'>

const JOIN_KEYWORDS = [
  'join applications',
  'application form',
  'approval',
  'review',
  'answers',
  'rules',
  'questions',
  'waiting room',
  'waiting list',
  'let in',
  'welcome',
]

const PREVIEW = {
  label: 'Preview',
  line: 'Choose what members and invitees see on the server card.',
  keywords: [
    'server browser',
    'card',
    'description',
    'topics',
    'note',
    'featured channel',
    'invites',
  ],
}

const ROWS: Record<ServerSettingsSection, RowText> = {
  preview: PREVIEW,
  invites: {
    label: 'Invite link',
    line: 'The link or code people join with.',
    keywords: ['invite', 'code', 'share'],
  },
  overview: {
    label: 'Name, about and appearance',
    line: 'Rename the server, describe it and change its banner and name colors.',
    keywords: ['rename', 'server name', 'about', 'description', 'banner', 'color', 'encrypt'],
  },
  widgets: { label: 'Widgets', keywords: ['embed', 'frame'] },
  messages: {
    label: 'System messages',
    line: 'Where join and leave messages go.',
    keywords: ['welcome', 'join', 'leave'],
  },
  features: {
    label: 'Features',
    line: 'Turn features on or off for everyone in this server.',
    keywords: ['switch', 'turn off', 'disable'],
  },
  uploads: {
    label: 'File expiry',
    line: 'How long files posted here are kept.',
    keywords: ['uploads', 'files', 'attachments'],
  },
  profiles: {
    label: 'Server profiles',
    line: 'What members may set in their own profile here.',
    keywords: ['nickname', 'profile'],
  },
  access: {
    label: 'Access',
    line: 'Who can join and read, passwords and guests.',
    keywords: ['password', 'join', 'guests', 'public', 'member list'],
  },
  safety: {
    label: 'Require two-factor for moderators',
    line: 'Choose who needs an authenticator to use moderator tools.',
    keywords: ['security', '2fa', 'totp', 'admins'],
  },
  federation: {
    label: 'Other instances',
    line: 'Choose which instances can send members and manage instance bans.',
    keywords: ['federation', 'remote', 'allow list', 'member limit'],
  },
  onboarding: {
    label: 'Onboarding',
    line: 'Join applications, rules, questions and the waiting list for new members.',
    keywords: JOIN_KEYWORDS,
  },
  automations: {
    label: 'Automations',
    line: 'Rules that act on their own: filters, welcomes, roles and more.',
    keywords: ['automod', 'filter', 'preset', 'rules', 'bot', 'schedule', 'welcome message'],
  },
  tickets: {
    label: 'Tickets',
    line: 'The tickets you can see, open and closed.',
    keywords: ['support', 'help desk', 'claim'],
  },
  roles: { label: 'Roles', keywords: ['permissions', 'role'] },
  channels: {
    label: 'Channels',
    keywords: ['category', 'topic', 'slowmode', 'channel permissions'],
  },
  members: {
    label: 'Members and admins',
    keywords: ['admin', 'make admin', 'member roles', 'perms'],
  },
  bans: { label: 'Bans', keywords: ['banned', 'unban'] },
  integrations: { label: 'Webhooks', keywords: ['integrations', 'bots', 'events'] },
  workspace_apps: {
    label: 'Workspace apps',
    line: 'Install, build and manage shared apps for this server.',
    keywords: ['apps', 'forms', 'sheets', 'templates', 'documents', 'board'],
  },
  applications: {
    label: 'Application seats and endorsements',
    keywords: ['oauth', 'applications', 'owner', 'vote'],
  },
  audit: { label: 'Audit log', keywords: ['history', 'changes'] },
  delete: { label: 'Delete server', keywords: ['remove'] },
}

// Rows that read differently on the built-in server, which has no rename, and whose Access holds
// only guest participation.
const BUILTIN: Partial<Record<ServerSettingsSection, RowText>> = {
  overview: {
    label: 'Appearance',
    line: 'The banner and name colors of the server.',
    keywords: ['banner', 'color', 'encrypt'],
  },
  access: {
    label: 'Guest participation',
    line: 'Whether guests can chat or join voice here.',
    keywords: ['guests', 'guest chat', 'guest voice'],
  },
}

// Members without the admin list, for viewers who only assign roles.
const MEMBERS_ONLY: RowText = { label: 'Members', keywords: ['member roles', 'roles'] }

// The row search finds for a section, as the viewer sees the section.
export const serverSettingsRows = (
  section: ServerSettingsSection,
  { perms, builtin }: ServerSettingsViewer
): SearchRow[] => {
  const text =
    section === 'members' && !hasPerm(perms, Perm.ManageAdmins)
      ? MEMBERS_ONLY
      : ((builtin ? BUILTIN[section] : undefined) ?? ROWS[section])
  const head: SearchRow = { section, id: `server_${section}`, ...text }
  return section === 'features' ? [head, ...featureSearchRows('features', false)] : [head]
}

// The anchor of a feature's row on a Features page, which settings search jumps to.
export const featureRowId = (key: string) => `feature_${key}`

// A row per feature a server (or a room, with `rooms`) turns on or off, for settings search.
export const featureSearchRows = (section: string, rooms: boolean): SearchRow[] =>
  FEATURES.filter(
    f => f.server !== null && (!rooms || f.p2p === 'own_app' || Array.isArray(f.p2p))
  ).map(f => ({
    section,
    id: featureRowId(f.key),
    label: f.label,
    line: f.line,
    keywords: [...f.keywords],
  }))

// The sections of a P2P room's settings. Every member sees them all; what someone may not
// change shows read-only inside.
export const ROOM_SECTIONS = [
  'overview',
  'preview',
  'roles',
  'channels',
  'invites',
  'access',
  'onboarding',
  'automations',
  'tickets',
  'features',
  'files',
  'webhooks',
  'visitors',
  'system',
  'members',
  'bans',
  'modlog',
  'leave',
] as const
export type RoomSettingsSection = (typeof ROOM_SECTIONS)[number]

export const ROOM_SECTION_TEXT: Record<RoomSettingsSection, { label: string; keywords: string[] }> =
  {
    preview: PREVIEW,
    overview: {
      label: 'Overview',
      keywords: ['rename', 'server name', 'server profiles', 'encrypt'],
    },
    roles: { label: 'Roles', keywords: ['permissions', 'role'] },
    channels: { label: 'Channels', keywords: ['category', 'topic', 'slowmode', 'voice'] },
    invites: { label: 'Invites', keywords: ['invite', 'code', 'link'] },
    features: { label: 'Features', keywords: ['switch', 'turn off', 'disable'] },
    files: { label: 'Files', keywords: ['file expiry', 'uploads', 'attachments', 'expire'] },
    webhooks: { label: 'Webhooks', keywords: ['integrations', 'bots', 'incoming'] },
    visitors: {
      label: 'Guests and frames',
      keywords: ['publish', 'bridge', 'public', 'widget', 'visitors', 'guest'],
    },
    system: { label: 'System messages', keywords: ['welcome', 'join', 'leave'] },
    access: {
      label: 'Access',
      keywords: ['join mode', 'password', 'history', 'earlier messages', 'new members'],
    },
    onboarding: {
      label: 'Onboarding',
      keywords: [...JOIN_KEYWORDS, 'member role'],
    },
    automations: {
      label: 'Automations',
      keywords: ['automod', 'filter', 'preset', 'rules', 'bot', 'schedule', 'welcome message'],
    },
    tickets: { label: 'Tickets', keywords: ['support', 'help desk'] },
    members: { label: 'Members', keywords: ['member', 'kick', 'roles'] },
    bans: { label: 'Bans', keywords: ['banned', 'unban'] },
    modlog: { label: 'Moderation log', keywords: ['audit', 'reason', 'kick', 'ban', 'roles'] },
    leave: { label: 'Leave', keywords: ['leave server', 'remove from this device'] },
  }
