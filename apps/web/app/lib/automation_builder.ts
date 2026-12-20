// The automation builder's model: the triggers, conditions and actions it offers with the fields
// each takes, and the edits it makes to an automation's body. Bodies stay in the shape the shared
// rules read (`crates/automation` `model.rs`); fields the builder doesn't show are kept as they
// are. Channel and role ids are as the place holds them; 0 is one still to pick.

import type { AutoEvent } from './automation'

export type Rec = Record<string, unknown>

export type FieldKind =
  | 'text'
  | 'long'
  | 'number'
  | 'seconds'
  | 'bool'
  | 'scope'
  | 'channel'
  | 'place'
  | 'category'
  | 'webhook'
  | 'role'
  | 'roles'
  | 'words'
  | 'choice'
  | 'than'
  | 'amount'
  | 'days'
  | 'clock'
  | 'schedule'
  | 'deadline'
  | 'condition'
  | 'conditions'
  | 'radio'
  | 'panel_mode'
  | 'panel_roles'
  | 'json'

export interface Field {
  key: string
  label: string
  kind: FieldKind
  // For `choice`: each value and how it reads.
  options?: readonly (readonly [string, string])[]
  // For `scope` and `channel`: voice channels rather than text ones.
  voice?: boolean
}

export type Group = 'moderation' | 'roles' | 'messages'

export interface Spec {
  type: string
  label: string
  fields: readonly Field[]
  // The item as the builder adds it.
  fresh: Rec
  group?: Group
}

const PER = [
  ['member', 'Per member'],
  ['channel', 'Per channel'],
  ['server', 'For the server'],
] as const

const field = (
  key: string,
  label: string,
  kind: FieldKind,
  more: Omit<Field, 'key' | 'label' | 'kind'> = {}
): Field => ({ key, label, kind, ...more })

const channels = field('channels', 'In', 'scope')

export const TRIGGERS: readonly Spec[] = [
  {
    type: 'message_sent',
    label: 'A message is sent',
    fields: [
      channels,
      field('edits', 'Also check edits', 'bool'),
      field('guard', 'Check it before it posts, so it can be blocked', 'bool'),
    ],
    fresh: { channels: 'all' },
  },
  {
    type: 'message_edited',
    label: 'A message is edited',
    fields: [channels],
    fresh: { channels: 'all' },
  },
  {
    type: 'message_deleted',
    label: 'A message is deleted',
    fields: [channels],
    fresh: { channels: 'all' },
  },
  {
    type: 'reaction_added',
    label: 'A reaction is added',
    fields: [channels, field('emojis', 'Only these emoji (one per line)', 'words')],
    fresh: { channels: 'all', emojis: [] },
  },
  {
    type: 'reaction_removed',
    label: 'A reaction is removed',
    fields: [channels, field('emojis', 'Only these emoji (one per line)', 'words')],
    fresh: { channels: 'all', emojis: [] },
  },
  {
    type: 'member_joined',
    label: 'Someone joins',
    fields: [field('guard', 'Check them before they join, so they can be stopped', 'bool')],
    fresh: {},
  },
  { type: 'member_admitted', label: 'A member is let in', fields: [], fresh: {} },
  { type: 'member_left', label: 'A member leaves', fields: [], fresh: {} },
  { type: 'profile_updated', label: 'A member changes their profile', fields: [], fresh: {} },
  {
    type: 'role_added',
    label: 'A member gets a role',
    fields: [field('roles', 'Roles', 'roles')],
    fresh: { roles: [] },
  },
  {
    type: 'role_removed',
    label: 'A member loses a role',
    fields: [field('roles', 'Roles', 'roles')],
    fresh: { roles: [] },
  },
  {
    type: 'voice_joined',
    label: 'A member joins voice',
    fields: [field('channels', 'In', 'scope', { voice: true })],
    fresh: { channels: 'all' },
  },
  {
    type: 'voice_left',
    label: 'A member leaves voice',
    fields: [field('channels', 'In', 'scope', { voice: true })],
    fresh: { channels: 'all' },
  },
  {
    type: 'schedule',
    label: 'On a schedule',
    fields: [field('schedule', 'When', 'schedule')],
    fresh: { schedule: { kind: 'daily', every: 1, at: '09:00' } },
  },
  {
    type: 'command',
    label: 'A command is run',
    fields: [
      field('name', 'Command', 'text'),
      field('description', 'What it does', 'text'),
      channels,
      field('args', 'Arguments', 'json'),
    ],
    fresh: { name: '', description: '', args: [], channels: 'all' },
  },
  {
    type: 'component',
    label: 'A button or menu is used',
    fields: [field('panel', 'Button or menu id', 'text')],
    fresh: { panel: '' },
  },
  {
    type: 'counter_reached',
    label: 'A counter reaches a target',
    fields: [
      field('counter', 'Counter', 'text'),
      field('value', 'Target', 'number'),
      field('levels', 'Use XP level thresholds', 'bool'),
    ],
    fresh: { counter: 'xp', value: 100 },
  },
  {
    type: 'join_rate',
    label: 'Many people join at once',
    fields: [field('joins', 'Joins', 'number'), field('seconds', 'Within (seconds)', 'number')],
    fresh: { joins: 10, seconds: 60 },
  },
  {
    type: 'staff_action_rate',
    label: 'A moderator takes many actions',
    fields: [
      field('actions', 'Actions, one per line (ban, kick, channel_delete, role_delete)', 'words'),
      field('count', 'More than', 'number'),
      field('minutes', 'Within (minutes)', 'number'),
    ],
    fresh: { actions: ['ban', 'kick'], count: 5, minutes: 2 },
  },
  {
    type: 'audit_entry',
    label: 'Something is logged',
    fields: [field('actions', 'Log actions (one per line)', 'words')],
    fresh: { actions: [] },
  },
  { type: 'report_filed', label: 'A message is reported', fields: [], fresh: {} },
]

const over = (label: string) => [field('over', label, 'number')]

export const CONDITIONS: readonly Spec[] = [
  {
    type: 'channel',
    label: 'In channels',
    fields: [field('scope', 'In', 'scope')],
    fresh: { scope: 'all' },
  },
  {
    type: 'has_role',
    label: 'Has a role',
    fields: [field('roles', 'Any of', 'roles')],
    fresh: { roles: [] },
  },
  {
    type: 'lacks_role',
    label: 'Lacks a role',
    fields: [field('roles', 'All of', 'roles')],
    fresh: { roles: [] },
  },
  { type: 'is_staff', label: 'Is staff', fields: [], fresh: {} },
  {
    type: 'account_age',
    label: 'Account age',
    fields: [field('minutes', 'Minutes', 'than')],
    fresh: { minutes: { under: 1440 } },
  },
  {
    type: 'member_time',
    label: 'Time in the server',
    fields: [field('minutes', 'Minutes', 'than')],
    fresh: { minutes: { under: 60 } },
  },
  { type: 'pending', label: 'Not let in yet', fields: [], fresh: {} },
  {
    type: 'author_kind',
    label: 'Sent by',
    fields: [
      field('kind', 'Sent by', 'choice', {
        options: [
          ['member', 'A member'],
          ['webhook', 'A webhook'],
          ['automation', 'An automation'],
        ],
      }),
    ],
    fresh: { kind: 'member' },
  },
  {
    type: 'has_attachment',
    label: 'Has files',
    fields: [field('at_least', 'At least', 'number')],
    fresh: { at_least: 1 },
  },
  { type: 'has_poll', label: 'Has a poll', fields: [], fresh: {} },
  { type: 'is_reply', label: 'Is a reply', fields: [], fresh: {} },
  { type: 'in_thread', label: 'Is in a thread', fields: [], fresh: {} },
  {
    type: 'keywords',
    label: 'Message has words',
    fields: [
      field('list', 'Words (one per line, * matches any letters)', 'words'),
      field('allow', 'Allowed anyway (one per line)', 'words'),
    ],
    fresh: { list: [], allow: [] },
  },
  {
    type: 'regex',
    label: 'Message matches a pattern',
    fields: [field('patterns', 'Patterns (one per line)', 'words')],
    fresh: { patterns: [] },
  },
  {
    type: 'links',
    label: 'Message has links',
    fields: [
      field('mode', 'Which links', 'choice', {
        options: [
          ['any', 'Any link'],
          ['invites', 'Invites'],
          ['not_allowed', 'Links to sites not allowed'],
        ],
      }),
      field('allow', 'Allowed sites (one per line)', 'words'),
      field('deny', 'Blocked sites (one per line)', 'words'),
    ],
    fresh: { mode: 'any', allow: [], deny: [] },
  },
  {
    type: 'mentions',
    label: 'Too many mentions',
    fields: [
      field('over', 'More than', 'number'),
      field('unique', 'Count each person once', 'bool'),
    ],
    fresh: { over: 5, unique: true },
  },
  {
    type: 'caps',
    label: 'Too many capitals',
    fields: [
      field('percent', 'Percent', 'number'),
      field('min_length', 'In messages at least this long', 'number'),
    ],
    fresh: { percent: 70, min_length: 10 },
  },
  { type: 'emoji', label: 'Too many emoji', fields: over('More than'), fresh: { over: 10 } },
  { type: 'lines', label: 'Too many lines', fields: over('More than'), fresh: { over: 20 } },
  {
    type: 'length',
    label: 'Too long',
    fields: over('More than (characters)'),
    fresh: { over: 1000 },
  },
  {
    type: 'rate',
    label: 'Sent too fast',
    fields: [
      field('count', 'Messages', 'number'),
      field('seconds', 'Within (seconds)', 'number'),
      field('per', 'Counted', 'choice', { options: PER }),
    ],
    fresh: { count: 5, seconds: 10, per: 'member' },
  },
  {
    type: 'duplicates',
    label: 'Sent the same thing again',
    fields: [field('count', 'Times', 'number'), field('seconds', 'Within (seconds)', 'number')],
    fresh: { count: 3, seconds: 60 },
  },
  {
    type: 'name',
    label: 'Name has words',
    fields: [field('list', 'Words (one per line)', 'words')],
    fresh: { list: [] },
  },
  {
    type: 'time_window',
    label: 'At certain times',
    fields: [
      field('days', 'Days', 'days'),
      field('from', 'From', 'clock'),
      field('to', 'To', 'clock'),
    ],
    fresh: {
      days: ['mon', 'tue', 'wed', 'thu', 'fri'],
      from: '09:00',
      to: '17:00',
    },
  },
  {
    type: 'cooldown',
    label: 'Not again for a while',
    fields: [
      field('seconds', 'Wait', 'seconds'),
      field('per', 'Counted', 'choice', { options: PER }),
    ],
    fresh: { seconds: 60, per: 'member' },
  },
  {
    type: 'reactions',
    label: 'Has reactions',
    fields: [field('emoji', 'Emoji', 'text'), field('at_least', 'At least', 'number')],
    fresh: { emoji: '', at_least: 3 },
  },
  {
    type: 'counter',
    label: 'A member’s counter',
    fields: [field('name', 'Counter', 'text'), field('at_least', 'At least', 'number')],
    fresh: { name: 'xp', at_least: 100 },
  },
  {
    type: 'chance',
    label: 'By chance',
    fields: [field('percent', 'Percent', 'number')],
    fresh: { percent: 50 },
  },
  {
    type: 'any',
    label: 'Any of these',
    fields: [field('of', 'Any of', 'conditions')],
    fresh: { of: [] },
  },
  {
    type: 'not',
    label: 'Not',
    fields: [field('of', 'Not', 'condition')],
    fresh: { of: { type: 'is_staff' } },
  },
]

const here = field('channel', 'Channel', 'place')

export const ACTIONS: readonly Spec[] = [
  {
    type: 'block',
    label: 'Block the message',
    fields: [
      field('message', 'Message to the sender', 'text'),
      field('report', 'Report it to the moderators', 'bool'),
    ],
    fresh: { message: '' },
    group: 'moderation',
  },
  {
    type: 'delete_message',
    label: 'Delete the message',
    fields: [],
    fresh: {},
    group: 'moderation',
  },
  {
    type: 'timeout',
    label: 'Time out',
    fields: [field('seconds', 'For', 'seconds')],
    fresh: { seconds: 600 },
    group: 'moderation',
  },
  { type: 'kick', label: 'Kick', fields: [], fresh: {}, group: 'moderation' },
  {
    type: 'ban',
    label: 'Ban',
    fields: [
      field('purge_hours', 'Delete their messages of the last hours', 'number'),
      field('then_unban', 'Unban right away (a soft ban)', 'bool'),
    ],
    fresh: { purge_hours: 0 },
    group: 'moderation',
  },
  {
    type: 'hold',
    label: 'Send to the waiting room',
    fields: [field('reason', 'Reason', 'text')],
    fresh: { reason: '' },
    group: 'moderation',
  },
  {
    type: 'quarantine',
    label: 'Remove admin permissions and roles, then hold',
    fields: [field('reason', 'Reason', 'text')],
    fresh: { reason: '' },
    group: 'moderation',
  },
  {
    type: 'strip_roles',
    label: 'Take all their roles',
    fields: [],
    fresh: {},
    group: 'moderation',
  },
  {
    type: 'add_role',
    label: 'Give a role',
    fields: [field('role', 'Role', 'role'), field('for_seconds', 'For (0: for good)', 'seconds')],
    fresh: { role: 0 },
    group: 'roles',
  },
  {
    type: 'remove_role',
    label: 'Take a role',
    fields: [field('role', 'Role', 'role')],
    fresh: { role: 0 },
    group: 'roles',
  },
  {
    type: 'toggle_role',
    label: 'Give or take a role',
    fields: [field('role', 'Role', 'role')],
    fresh: { role: 0 },
    group: 'roles',
  },
  {
    type: 'notify',
    label: 'Tell them privately',
    fields: [field('text', 'Text', 'long')],
    fresh: { text: '' },
    group: 'messages',
  },
  {
    type: 'reply',
    label: 'Reply',
    fields: [field('text', 'Text', 'long'), field('ping', 'Mention them', 'bool')],
    fresh: { text: '' },
    group: 'messages',
  },
  {
    type: 'send_message',
    label: 'Send a message',
    fields: [
      here,
      field('text', 'Text', 'long'),
      field('ping', 'Let mentions ping', 'bool'),
      field('embed', 'Embed', 'json'),
      field('components', 'Buttons and menus', 'json'),
    ],
    fresh: { channel: 'here', text: '' },
    group: 'messages',
  },
  {
    type: 'react',
    label: 'React',
    fields: [field('emojis', 'Emoji (one per line)', 'words')],
    fresh: { emojis: [] },
    group: 'messages',
  },
  {
    type: 'start_thread',
    label: 'Start a thread',
    fields: [field('name', 'Thread name', 'text')],
    fresh: { name: '{member}' },
    group: 'messages',
  },
  { type: 'pin', label: 'Pin the message', fields: [], fresh: {}, group: 'messages' },
  {
    type: 'log',
    label: 'Log it',
    fields: [
      field('channel', 'In', 'channel'),
      field('content', 'Include', 'choice', {
        options: [
          ['metadata', 'Who, where and when'],
          ['text', 'The message text too'],
        ],
      }),
    ],
    fresh: { channel: 0, content: 'metadata' },
    group: 'messages',
  },
  {
    type: 'alert',
    label: 'Alert',
    fields: [field('channel', 'In', 'channel'), field('text', 'Text', 'long')],
    fresh: { channel: 0, text: '' },
    group: 'messages',
  },
  {
    type: 'lock_channel',
    label: 'Lock a channel',
    fields: [here, field('for_seconds', 'For (0: until unlocked)', 'seconds')],
    fresh: { channel: 'here' },
    group: 'moderation',
  },
  {
    type: 'unlock_channel',
    label: 'Unlock a channel',
    fields: [here],
    fresh: { channel: 'here' },
    group: 'moderation',
  },
  {
    type: 'slowmode',
    label: 'Slow mode',
    fields: [
      here,
      field('seconds', 'One message every', 'seconds'),
      field('for_seconds', 'For (0: until changed)', 'seconds'),
    ],
    fresh: { channel: 'here', seconds: 30 },
    group: 'moderation',
  },
  {
    type: 'pause_joins',
    label: 'Pause joins',
    fields: [field('minutes', 'For (minutes)', 'number')],
    fresh: { minutes: 30 },
    group: 'moderation',
  },
  {
    type: 'require_approval',
    label: 'Ask moderators to let people in',
    fields: [field('minutes', 'For (minutes)', 'number')],
    fresh: { minutes: 60 },
    group: 'moderation',
  },
  {
    type: 'webhook_out',
    label: 'Send event details to a webhook',
    fields: [field('hook', 'Outgoing webhook', 'webhook')],
    fresh: { hook: 0 },
    group: 'messages',
  },
  {
    type: 'counter_add',
    label: 'Add to a counter',
    fields: [field('name', 'Counter', 'text'), field('amount', 'Amount', 'amount')],
    fresh: { name: 'xp', amount: { fixed: 1 } },
    group: 'messages',
  },
  {
    type: 'counter_set',
    label: 'Set a counter',
    fields: [field('name', 'Counter', 'text'), field('value', 'Value', 'number')],
    fresh: { name: 'xp', value: 0 },
    group: 'messages',
  },
  {
    type: 'rename_channel',
    label: 'Rename a channel',
    fields: [field('channel', 'Channel', 'channel'), field('text', 'New name', 'text')],
    fresh: { channel: 0, text: '' },
    group: 'messages',
  },
  {
    type: 'delete_older',
    label: 'Clear old messages',
    fields: [field('channel', 'In', 'channel'), field('age_seconds', 'Older than', 'seconds')],
    fresh: { channel: 0, age_seconds: 86400 },
    group: 'moderation',
  },
  {
    type: 'report',
    label: 'Report it',
    fields: [field('reason', 'Reason', 'text'), field('note', 'Note', 'text')],
    fresh: { reason: '' },
    group: 'moderation',
  },
]

// The kits whose state the builder edits, by `kit`.
export const KITS: readonly Spec[] = [
  {
    type: 'giveaway',
    label: 'Giveaway',
    fields: [
      field('prize', 'Prize', 'text'),
      field('channel', 'Post in', 'channel'),
      field('winners', 'Number of winners (1–20)', 'number'),
      field('ends_at', 'Enter until', 'deadline'),
      field('requirements', 'Entry requirements', 'conditions'),
    ],
    fresh: { kit: 'giveaway', prize: '', channel: 0, winners: 1, ends_at: 0, requirements: [] },
  },
  {
    type: 'starboard',
    label: 'Starboard',
    fields: [
      field('channel', 'Repost in', 'channel'),
      field('emoji', 'Emoji', 'text'),
      field('threshold', 'Reactions needed', 'number'),
      field('self_star', "Count the author's own", 'bool'),
    ],
    fresh: { kit: 'starboard', emoji: '⭐', threshold: 3, channel: 0, self_star: false },
  },
  {
    type: 'sticky',
    label: 'Sticky message',
    fields: [
      field('channel', 'In', 'channel'),
      field('text', 'Text', 'long'),
      field('every', 'After this many messages', 'number'),
      field('min_seconds', 'And at least', 'seconds'),
    ],
    fresh: { kit: 'sticky', channel: 0, text: '', every: 5, min_seconds: 30 },
  },
  {
    type: 'role_panel',
    label: 'Role panel',
    fields: [
      field('style', 'Show as', 'radio', {
        options: [
          ['buttons', 'Buttons'],
          ['menu', 'A menu'],
        ],
      }),
      field('mode', 'How picks work', 'panel_mode'),
      field('roles', 'Roles', 'panel_roles'),
    ],
    fresh: { kit: 'role_panel', mode: { kind: 'toggle' }, roles: [], style: 'buttons' },
  },
  {
    type: 'tickets',
    label: 'Tickets',
    fields: [
      field('category', 'Open in', 'category'),
      field('staff_roles', 'Staff', 'roles'),
      field('name', 'Channel name', 'text'),
      field('max_open_per_member', 'Open at once per member', 'number'),
      field('intro', 'First message', 'long'),
      field('close_after_days', 'Delete closed tickets after days (0: keep)', 'number'),
    ],
    fresh: {
      kit: 'tickets',
      category: 0,
      staff_roles: [],
      name: 'ticket-{count}',
      max_open_per_member: 3,
      intro: '',
      close_after_days: 30,
    },
  },
]

export const PANEL_MODES = [
  ['toggle', 'Toggle'],
  ['unique', 'Pick one'],
  ['verify', 'Add only'],
  ['drop', 'Remove only'],
  ['reversed', 'Opt out'],
  ['binding', 'Pick once'],
  ['limit', 'Up to a limit'],
] as const

export interface PanelPick {
  id: string
  name: string
  // Carries permissions beyond Mention everyone.
  privileged?: boolean
}

// Preserve a custom label when changing roles. An explicit permission grant belongs
// to the role it was made for and must be confirmed again for its replacement.
export function panelChoice(
  item: Rec,
  roles: readonly PanelPick[],
  id: string,
  wireId: (id: string) => string | number
): Rec {
  const was = roles.find(r => r.id === String(item.role))
  const fallback = roles.find(r => r.id === id)?.name.slice(0, 80) ?? ''
  const label =
    !item.label || item.label === was?.name || (!item.role && item.label === 'Role')
      ? fallback
      : item.label
  return { ...item, role: wireId(id), label, may_give: false }
}

// A member's own pick cannot be used to give a second role with permissions.
export const ownerTrigger = (trigger: Rec) =>
  ['role_added', 'role_removed', 'audit_entry', 'staff_action_rate'].includes(String(trigger.type))

export function grantsPermissions(action: Rec, roles: readonly PanelPick[]) {
  return (
    (action.type === 'add_role' || action.type === 'toggle_role') &&
    roles.some(role => role.privileged && role.id === String(action.role))
  )
}

export function bundledRoles(
  bodies: readonly Rec[],
  roles: readonly PanelPick[]
): Map<string, Set<string>> {
  const out = new Map<string, Set<string>>()
  for (const body of bodies) {
    const trigger = triggerOf(body)
    if (body.enabled === false || trigger.type !== 'role_added') continue
    const wanted = Array.isArray(trigger.roles) ? trigger.roles.map(String) : []
    for (const action of recsOf(body.actions)) {
      if (!grantsPermissions(action, roles)) continue
      const given = roles.find(next => next.id === String(action.role))
      if (!given) continue
      for (const role of roles) {
        if (wanted.length && !wanted.includes(role.id)) continue
        if (role.id === given.id) continue
        const names = out.get(role.id) ?? new Set<string>()
        names.add(given.name)
        out.set(role.id, names)
      }
    }
  }
  return out
}

// The kit of an automation the builder edits, with its spec; null for none or one it doesn't.
export const kitOf = (body: Rec): { spec: Spec; kit: Rec } | null => {
  const kit = isRec(body.kit) ? body.kit : null
  const spec = kit && KITS.find(k => k.type === kit.kit)
  return kit && spec ? { spec, kit } : null
}

// What the builder knows of an item: its spec, or one that edits its own fields as they are, for
// a kind it doesn't offer (a kit's action, one saved elsewhere).
export const specOf = (list: readonly Spec[], item: Rec): Spec => {
  const type = typeof item.type === 'string' ? item.type : ''
  const known = list.find(s => s.type === type)
  if (known) return known
  // A panel post only belongs to its preset. It can't be added to an unrelated automation.
  if (type === 'post_giveaway') return { type, label: 'Post giveaway', fields: [], fresh: {} }
  if (type === 'post_panel')
    return {
      type,
      label: 'Post role panel',
      fields: [field('channel', 'Panel channel', 'channel'), field('text', 'Panel text', 'long')],
      fresh: { channel: 0, text: '' },
    }
  const fields = Object.keys(item)
    .filter(k => !['type', 'aid', 'after', 'after_post'].includes(k))
    .map(k => field(k, k.replaceAll('_', ' '), 'json'))
  return { type, label: type.replaceAll('_', ' '), fields, fresh: {} }
}

const isRec = (x: unknown): x is Rec => typeof x === 'object' && x !== null && !Array.isArray(x)

export const recsOf = (x: unknown): Rec[] => (Array.isArray(x) ? x.filter(isRec) : [])

// An automation as the builder starts one.
export const blankAutomation = (): Rec => ({
  name: '',
  enabled: true,
  tz: 'UTC',
  trigger: { type: 'message_sent', channels: 'all' },
  conditions: [],
  actions: [],
})

export const triggerOf = (body: Rec): Rec => (isRec(body.trigger) ? body.trigger : { type: '' })

// The item as `spec` has it, keeping what every action carries (its id and delays).
export const retyped = (item: Rec, spec: Spec): Rec => {
  const kept = Object.fromEntries(
    Object.entries(item).filter(([k]) => ['aid', 'after', 'after_post'].includes(k))
  )
  return { ...kept, type: spec.type, ...structuredClone(spec.fresh) }
}

// An action id the actions don't hold yet.
export const freshAid = (actions: readonly Rec[]) => {
  for (let n = actions.length + 1; ; n++) {
    const aid = `a${n}`
    if (!actions.some(a => a.aid === aid)) return aid
  }
}

export const withAction = (body: Rec, spec: Spec): Rec => {
  const actions = recsOf(body.actions)
  return { ...body, actions: [...actions, retyped({ aid: freshAid(actions) }, spec)] }
}

export const withCondition = (body: Rec, spec: Spec): Rec => ({
  ...body,
  conditions: [...recsOf(body.conditions), retyped({}, spec)],
})

export const replaced = <T>(list: readonly T[], i: number, next: T): T[] =>
  list.map((x, j) => (j === i ? next : x))

export const removed = <T>(list: readonly T[], i: number): T[] => list.filter((_, j) => j !== i)

// The list with item `i` moved `by` places, as far as the ends allow.
export const moved = <T>(list: readonly T[], i: number, by: number): T[] => {
  const to = Math.max(0, Math.min(list.length - 1, i + by))
  if (to === i || i < 0 || i >= list.length) return [...list]
  const out = removed(list, i)
  out.splice(to, 0, list[i])
  return out
}

// A count of seconds as the builder shows it: in the largest unit that holds it whole.
export type Unit = 'seconds' | 'minutes' | 'hours' | 'days'
export const UNITS: readonly (readonly [Unit, number])[] = [
  ['days', 86400],
  ['hours', 3600],
  ['minutes', 60],
  ['seconds', 1],
]

export const inUnits = (seconds: number): { amount: number; unit: Unit } => {
  if (seconds === 0) return { amount: 0, unit: 'minutes' }
  const [unit, size] = UNITS.find(([, size]) => seconds % size === 0) ?? ['seconds', 1]
  return { amount: seconds / size, unit }
}

export const toSeconds = (amount: number, unit: Unit) =>
  Math.max(0, Math.round(amount * (UNITS.find(([u]) => u === unit)?.[1] ?? 1)))

// A channel scope as `{ mode, ids }`: `all`, or the channels and categories it names.
export type ScopeMode = 'all' | 'only' | 'except'
export interface ScopeView {
  mode: ScopeMode
  channels: string[]
  categories: string[]
}

export const scopeView = (scope: unknown): ScopeView => {
  if (!isRec(scope)) return { mode: 'all', channels: [], categories: [] }
  const mode: ScopeMode = Array.isArray(scope.only)
    ? 'only'
    : Array.isArray(scope.except)
      ? 'except'
      : 'all'
  const refs = recsOf(mode === 'only' ? scope.only : mode === 'except' ? scope.except : [])
  const ids = (key: string) =>
    refs.flatMap(r => (key in r && r[key] !== null && r[key] !== 0 ? [String(r[key])] : []))
  return { mode, channels: ids('channel'), categories: ids('category') }
}

export const scopeOf = (view: ScopeView, wireId: (id: string) => string | number): string | Rec => {
  if (view.mode === 'all') return 'all'
  return {
    [view.mode]: [
      ...view.channels.map(id => ({ channel: wireId(id) })),
      ...view.categories.map(id => ({ category: wireId(id) })),
    ],
  }
}

// The groups of the list's filter an automation falls in, by what it does.
export const groupsOf = (body: Rec): Group[] => {
  const groups = new Set<Group>()
  for (const a of recsOf(body.actions)) {
    const g = ACTIONS.find(s => s.type === a.type)?.group
    if (g) groups.add(g)
  }
  const kit = isRec(body.kit) ? body.kit.kit : null
  if (kit === 'role_panel') groups.add('roles')
  return [...groups]
}

// Whether a builder screen's channel and role pickers have something left to pick: an id of 0,
// as presets leave them.
export const unfilled = (x: unknown): number => {
  if (Array.isArray(x)) return x.reduce((n: number, v) => n + unfilled(v), 0)
  if (!isRec(x)) return 0
  return Object.entries(x).reduce(
    (n, [k, v]) =>
      n +
      (['channel', 'category', 'role', 'hub_channel', 'hook'].includes(k) && v === 0
        ? 1
        : unfilled(v)),
    0
  )
}

// The sample a builder tries an automation on.
export interface Sample {
  // Who did it, by username or member key.
  member: string
  channel: string | null
  text: string
  emoji: string
  role: string | null
}

const MESSAGE = new Set(['message_sent', 'message_edited', 'message_deleted'])
const REACTION = new Set(['reaction_added', 'reaction_removed'])
const IN_CHANNEL = new Set([
  ...MESSAGE,
  ...REACTION,
  'voice_joined',
  'voice_left',
  'command',
  'component',
])
const NO_MEMBER = new Set(['schedule', 'join_rate', 'feed_item'])

// The event of `trigger` the sample stands for, at `at` (unix seconds).
export const sampleEvent = (
  trigger: Rec,
  s: Sample,
  at: number,
  wireId: (id: string) => string | number
): AutoEvent => {
  const kind = typeof trigger.type === 'string' ? trigger.type : ''
  const event: Rec = { kind, at }
  if (IN_CHANNEL.has(kind) && s.channel !== null) event.channel = wireId(s.channel)
  if (!NO_MEMBER.has(kind) && s.member) event.member = { name: s.member }
  if (MESSAGE.has(kind) || REACTION.has(kind)) event.content = { text: s.text }
  if (REACTION.has(kind)) event.emoji = s.emoji
  if ((kind === 'role_added' || kind === 'role_removed') && s.role !== null)
    event.role = wireId(s.role)
  if (kind === 'component' && typeof trigger.panel === 'string') event.component = trigger.panel
  if (kind === 'staff_action_rate' && Array.isArray(trigger.actions)) {
    const action = String(trigger.actions[0] ?? 'ban')
    event.action = action
    event.by = s.member
    const hits = Math.min(1001, Math.max(0, Number(trigger.count) + 1))
    event.staff_actions = { [action]: Array.from({ length: hits }, () => at) }
  }
  if (kind === 'counter_reached') {
    const value = trigger.levels ? 100 : Number(trigger.value)
    event.counter = trigger.counter
    event.counter_before = value - 1
    event.counter_value = value
  }
  if (kind === 'join_rate')
    event.joins = {
      count: typeof trigger.joins === 'number' ? trigger.joins : 0,
      seconds: typeof trigger.seconds === 'number' ? trigger.seconds : 0,
    }
  return event as unknown as AutoEvent
}

// The problems of a save that belong to a part of the builder: the trigger, condition `i`, action
// `i`, or the rest (`''`).
export type ProblemAt = 'trigger' | 'kit' | `conditions.${number}` | `actions.${number}` | ''
export const problemAt = (path: string): ProblemAt => {
  const [head, i] = path.split('.')
  if (head === 'trigger') return 'trigger'
  if (head === 'kit') return 'kit'
  if ((head === 'conditions' || head === 'actions') && /^\d+$/.test(i ?? ''))
    return `${head}.${Number(i)}` as ProblemAt
  return ''
}

// A problem as the builder says it: the field it is about, then why.
export const problemLine = (path: string, reason: string) => {
  const at = problemAt(path)
  const rest = path.split('.').slice(at === '' ? 0 : at === 'trigger' || at === 'kit' ? 1 : 2)
  const what = rest
    .filter(p => !/^\d+$/.test(p))
    .join(' ')
    .replaceAll('_', ' ')
  const why = reason.replaceAll('_', ' ')
  return what ? `${what}: ${why}` : why
}

export const DAYS = [
  ['mon', 'Mon'],
  ['tue', 'Tue'],
  ['wed', 'Wed'],
  ['thu', 'Thu'],
  ['fri', 'Fri'],
  ['sat', 'Sat'],
  ['sun', 'Sun'],
] as const

export type Repeat = 'once' | 'every' | 'hourly' | 'daily' | 'weekly' | 'monthly'

export const REPEATS: readonly (readonly [Repeat, string])[] = [
  ['once', 'Once'],
  ['every', 'Every few minutes'],
  ['hourly', 'Every few hours'],
  ['daily', 'Every few days'],
  ['weekly', 'On days of the week'],
  ['monthly', 'On a day of the month'],
]

// A schedule of `kind` as the builder starts one, keeping the time of day of the one before.
export const freshSchedule = (kind: Repeat, was: Rec, now: number): Rec => {
  const at = typeof was.at === 'string' ? was.at : '09:00'
  switch (kind) {
    case 'once':
      return { kind, at: now + 3600 }
    case 'every':
      return { kind, minutes: 60 }
    case 'hourly':
      return { kind, every: 1, minute: 0 }
    case 'daily':
      return { kind, every: 1, at }
    case 'weekly':
      return { kind, days: ['mon'], at }
    case 'monthly':
      return { kind, day: 1, at }
  }
}

// Whether an item fits the automation as it stands: as it is, only as an action run after the
// message posts (in a guard), or not at all. The shared rules decide, through `validate`; every
// id still to pick reads as picked.
export type Fit = 'yes' | 'after_post' | 'no'
export type Validate = (body: Rec) => readonly { path: string; reason: string }[]

const picked = (x: unknown): unknown => {
  if (Array.isArray(x)) return x.map(picked)
  if (!isRec(x)) return x
  return Object.fromEntries(
    Object.entries(x).map(([k, v]) => [
      k,
      ['channel', 'category', 'role'].includes(k) && v === 0 ? 1 : picked(v),
    ])
  )
}

const refused = (
  validate: Validate,
  body: Rec,
  list: 'actions' | 'conditions',
  item: Rec,
  sub = ''
) => {
  const items = recsOf(body[list])
  const path = `${list}.${items.length}${sub}`
  return validate(picked({ ...body, [list]: [...items, item] }) as Rec).some(
    p => p.path === path && p.reason === 'not_allowed'
  )
}

export const fitOf = (
  validate: Validate,
  body: Rec,
  list: 'actions' | 'conditions',
  spec: Spec
): Fit => {
  const item = retyped(list === 'actions' ? { aid: freshAid(recsOf(body.actions)) } : {}, spec)
  if (!refused(validate, body, list, item)) return 'yes'
  if (list === 'actions' && !refused(validate, body, list, { ...item, after_post: true }))
    return 'after_post'
  return 'no'
}

// Whether the automation's posts may go where its event happened.
export const hereFits = (validate: Validate, body: Rec) =>
  !refused(
    validate,
    body,
    'actions',
    { aid: freshAid(recsOf(body.actions)), type: 'send_message', channel: 'here', text: 'x' },
    '.channel'
  )

// The item added where it fits: an action that fits only after the message posts runs then, and
// one that would post where the event happened, where that isn't allowed (`here` false), posts
// in a channel still to pick.
export const fitted = (
  body: Rec,
  list: 'actions' | 'conditions',
  spec: Spec,
  fit: Fit,
  here = true
): Rec => {
  if (list === 'conditions') return withCondition(body, spec)
  const next = withAction(body, spec)
  const actions = recsOf(next.actions)
  const last = { ...actions[actions.length - 1] }
  if (fit === 'after_post') last.after_post = true
  for (const f of spec.fields) if (f.kind === 'place' && !here) last[f.key] = { channel: 0 }
  return { ...next, actions: replaced(actions, actions.length - 1, last) }
}

const WHY: Record<string, string> = {
  disabled: 'It was off',
  invalid: 'It no longer passes the rules',
  paused_owner: "Its owner can't run it",
  paused_all: 'All automations were paused',
  loop: 'It would have set itself off again',
  expired: 'The event waited too long',
  event_cap: 'The event set off too many runs',
  queue_full: 'Too many runs were waiting',
  not_built: "This doesn't run yet",
  trigger: "The trigger didn't take the event",
  conditions: "Its conditions weren't met",
  unseen: "Its owner can't see the channel",
  cant_act: "It can't act on that member",
  gone: 'There was nothing left to act on',
  already: 'It was in effect already',
  merged: 'It acted on them this minute already',
  cant_send: "Its owner can't send there",
  rate: 'It posted too often',
  above: 'The role is above what it can give',
  cap: 'It changed this too often',
  changed: 'Someone changed it since',
  missed: 'Its time passed before it could run',
  skipped: 'It was done already',
  refused: "It wasn't allowed",
  failed: 'It failed',
  unknown: "This device doesn't know this action",
}

// Why a run, or an action of one, came to nothing, as the run history says it.
export const whyLine = (code: string) => WHY[code] ?? code.replaceAll('_', ' ')
