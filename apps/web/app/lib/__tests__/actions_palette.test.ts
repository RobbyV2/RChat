import { unnamed, notAName } from '../names'
import { peerStorage } from '../client/keys'
import { HostedServer } from '../place/place'
import { shownPeer } from './shown_peer'
import { afterEach, beforeAll, beforeEach, expect, test } from 'bun:test'
import { Copy, Trash2 } from 'lucide-react'
import { ctxFor, paletteCtx } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { menuItems } from '../actions/menu'
import { paletteCommands } from '../actions/palette'
import { actionById, allActions, defineAction, runAction } from '../actions/registry'
import type { Args, Target } from '../actions/types'
import { shareOrigin } from '../instances'
import { api, home } from './home_instance'
import { client } from '../client/client'
import { parseBook, type Book } from '../client/book'
import { EMPTY_NOTIFY } from '../notify'
import { shortcutLabel } from '../shortcuts'
import { bindLabel, defaultBinds } from '../voice_input'

import type { PaletteCommand } from '../palette'
import { buildSections, flatItems, type ResultCtx } from '../palette_results'
import { closePalette, usePaletteUi } from '../palette_store'
import { setSharing, sharing } from '../platform'
import { emptySelection, toggle } from '../selection'
import { useStore, type ConfirmRequest } from '../store'
import type { RChatState } from '../store_types'
import { Perm } from '../types'
import { drain, me, member, msg, paged, role, serverDetail, user } from './fixtures'
import { Secret } from '../secret'
import { loadPerms } from './helpers/perms'

const real = Object.fromEntries(
  Object.entries(useStore.getState()).filter(([, v]) => typeof v === 'function')
)
const realSharing = sharing()
const realSearch = api.search

beforeAll(async () => {
  await loadPerms()
  registerAppActions()
})

// The pinned rows describe one session with no saved switch targets.
let previousBook: Book
beforeEach(() => {
  previousBook = client.book.getState()
  client.book.setState(parseBook(null), true)
})

afterEach(() => {
  setSharing(realSharing)
  api.search = realSearch
  closePalette()
  usePaletteUi.setState({ poll: null })
  useStore.setState({
    ...real,
    token: null,
    me: null,
    guest: false,
    servers: {},
    members: {},
    dms: [],
    view: null,
    panel: null,
    selection: null,
    messages: {},
    timeouts: {},
    friends: paged([]),
    incomingRequests: paged([]),
    blockList: paged([]),
    blocked: {},
    notifyPrefs: EMPTY_NOTIFY,
    call: null,
    voice: null,
    toast: null,
    confirm: null,
    contextMenu: null,
    streamer: false,
  })
  client.book.setState(previousBook, true)
})

const MOD = Perm.ViewAuditLog | Perm.ManageWebhooks | Perm.TimeoutMembers
const HOUR = 3_600_000
const general = [msg(1, { author: user('bob') }), msg(2), msg(3)]
const bobby = user('bob', { display_name: 'Bobby' })

// Alice moderates server s (ViewAuditLog | ManageWebhooks | TimeoutMembers) and views #general;
// bob is timed out, carol asked to be friends, dave is a friend and erin is blocked.
// No P2P for alice, on or kept on this device: the rows that need it (Settings: P2P) stay out.
const noP2p = () => {
  shownPeer().useP2p.setState({ account: null, enabled: false })
  localStorage.removeItem(
    peerStorage(paletteCtx(useStore.getState()).acct.conn, 'alice').scoped('rchat_p2p:alice')
  )
}

const reset = (over: Partial<RChatState> = {}) => {
  noP2p()
  useStore.setState({
    token: Secret.of('tok'),
    guest: false,
    me: me('alice', {
      can_create_servers: true,
      servers: [
        {
          name: 's',
          display_name: 'Space',
          creator: null,
          is_admin: false,
          banner_color: null,
          icon_image: null,
          icon_kind: 'identicon' as const,
          name_color: null,
          profiles_mode: 'all' as const,
          timed_out_remaining: null,
          timed_out_until: null,
        },
        {
          name: 'rchat',
          display_name: 'Lobby',
          creator: null,
          is_admin: false,
          banner_color: null,
          icon_image: null,
          icon_kind: 'identicon' as const,
          name_color: null,
          profiles_mode: 'all' as const,
          timed_out_remaining: null,
          timed_out_until: null,
        },
      ],
    }),
    servers: {
      s: serverDetail('s', {
        display_name: 'Space',
        channels: [
          {
            id: 1,
            name: 'general',
            kind: 'text',
            slowmode_seconds: 0,
            category_id: null,
            my_perms: null,
            topic: null,
          },
          {
            id: 2,
            name: 'Lounge',
            kind: 'voice',
            slowmode_seconds: 0,
            category_id: null,
            my_perms: null,
            topic: null,
          },
          {
            id: 3,
            name: 'news',
            kind: 'text',
            slowmode_seconds: 0,
            category_id: null,
            my_perms: null,
            topic: null,
          },
        ],
        roles: [role(1, '#f00', MOD)],
        read_only: [3],
      }),
      rchat: serverDetail('rchat', {
        channels: [
          {
            id: 10,
            name: 'lobby',
            kind: 'text',
            slowmode_seconds: 0,
            category_id: null,
            my_perms: null,
            topic: null,
          },
        ],
      }),
    },
    members: {
      s: paged([member('alice', { role_ids: [1] }), member('bob', { display_name: 'Bob' })]),
    },
    memberInfo: {},
    interacted: {},
    dms: [],
    view: { kind: 'channel', server: 's', channelId: 1 },
    panel: null,
    profile: null,
    selection: null,
    messages: { c1: general },
    timeouts: { s: { bob: { ends: Date.now() + HOUR, reason: null } } },
    friends: paged([{ user: user('dave', { display_name: 'Dave' }), since: 1, online: false }]),
    onlineFriends: paged([]),
    incomingRequests: paged([
      { user: user('carol', { display_name: 'Carol' }), created_at: 1, incoming: true },
    ]),
    blockList: paged([{ user: user('erin', { display_name: 'Erin' }), blocked_at: 1 }]),
    blocked: { erin: true },
    notifyPrefs: EMPTY_NOTIFY,
    call: null,
    voice: null,
    home: false,
    theme: 'dark',
    streamer: false,
    typingOn: true,
    anim: { on: false, motion: 'device', style: 'subtle', custom: {} },
    profanityOn: true,
    showSpoilers: 'click',
    ...over,
  })
  return useStore.getState()
}

const channelState = () => reset()

const dmState = () =>
  reset({
    dms: [
      {
        id: 9,
        other: bobby,
        is_self: false,
        closed: false,
        friend: false,
        last_message_at: null,
        last_message_id: null,
        seal: { forced: false, on: false },
      },
    ],
    view: { kind: 'dm', dmId: 9 },
  })

const voiceState = () =>
  reset({
    dms: [
      {
        id: 9,
        other: bobby,
        is_self: false,
        closed: false,
        friend: false,
        last_message_at: null,
        last_message_id: null,
        seal: { forced: false, on: false },
      },
    ],
    call: {
      dmId: 9,
      dmUsers: ['alice', 'bob'],
      state: 'active',
      from: 'alice',
      kind: 'rtc',
      video: false,
      since: 1,
    },
    voice: { server: 's', channelId: 2 },
  })

const mutedState = () =>
  reset({
    notifyPrefs: {
      ...EMPTY_NOTIFY,
      servers: Object.assign(Object.create(null), { s: { muteUntil: 'forever' } }),
      channels: Object.assign(Object.create(null), { 1: { muteUntil: Date.now() + HOUR } }),
    },
    theme: 'light',
    streamer: true,
    typingOn: false,
    anim: { on: true, motion: 'device', style: 'subtle', custom: {} },
    profanityOn: false,
    showSpoilers: 'always',
    me: { ...me('alice'), appear_offline: true, servers: [] },
  })

const selectionState = () => reset({ selection: toggle(emptySelection('c1'), general[0]) })

const threadState = () => reset({ panel: { kind: 'thread', root: msg(2, { reply_count: 1 }) } })

const homeState = () => reset({ view: null, home: true })

const awayState = () => reset({ view: null, home: false })

const voiceChannelState = () => reset({ view: { kind: 'channel', server: 's', channelId: 2 } })

const readOnlyState = () => reset({ view: { kind: 'channel', server: 's', channelId: 3 } })

const lobbyState = () => reset({ view: { kind: 'channel', server: 'rchat', channelId: 10 } })

const selfDmState = () =>
  reset({
    dms: [
      {
        id: 4,
        other: user('alice'),
        is_self: true,
        closed: false,
        friend: false,
        last_message_at: null,
        last_message_id: null,
        seal: { forced: false, on: false },
      },
    ],
    view: { kind: 'dm', dmId: 4 },
  })

const blockedDmState = () =>
  reset({
    dms: [
      {
        id: 5,
        other: user('erin', { display_name: 'Erin' }),
        is_self: false,
        closed: false,
        friend: false,
        last_message_at: null,
        last_message_id: null,
        seal: { forced: false, on: false },
      },
    ],
    view: { kind: 'dm', dmId: 5 },
  })

// A channel of a server whose details haven't loaded.
const unloadedState = () => reset({ view: { kind: 'channel', server: 'x', channelId: 77 } })

const guestState = () =>
  reset({
    guest: true,
    me: null,
    token: null,
    friends: paged([]),
    incomingRequests: paged([]),
    blockList: paged([]),
    timeouts: {},
  })

const signedOutState = () => reset({ me: null, token: null, view: null })

const STATES: Record<string, () => RChatState> = {
  channelState,
  dmState,
  voiceState,
  mutedState,
  selectionState,
  threadState,
  homeState,
  guestState,
  signedOutState,
  unloadedState,
}

// The DM list's sort and filter rows (store_dm_list.test.ts covers them); the pins below leave them out.
const DM_LIST_ROWS = new Set([
  'dms_sort_recent',
  'dms_sort_oldest',
  'dms_sort_name',
  'dms_sort_custom',
  'dms_unread_top',
  'dms_friends_only',
  'dms_unread_only',
  'dms_clear_filters',
])

const rows = (st: RChatState = useStore.getState()) =>
  paletteCommands(paletteCtx(st)).filter(r => !DM_LIST_ROWS.has(r.id))
const rowsById = (st: RChatState) => Object.fromEntries(rows(st).map(r => [r.id, r]))
const ids = (st: RChatState) => rows(st).map(r => r.id)
const order = (st: RChatState) => ids(st).join(' ')

// The palette's ids (palette_commands.ts), all reachable from fixture states: alice moderates
// server s with ViewAuditLog | ManageWebhooks | TimeoutMembers, views #general, has bob
// timed out, carol's incoming request, friend dave, blocked erin.
const IDS = [
  'home',
  'letters',
  'new_letter',
  'browse_servers',
  'inbox',
  'mark_read_here',
  'jump_unread',
  'jump_present',
  'select',
  'pins',
  'open_threads',
  'copy_link_here',
  'search_channel',
  'jump_date',
  'mute_here',
  'level_here',
  'mark_server_read',
  'mute_server',
  'level_server',
  'server_settings',
  'audit_log',
  'webhooks',
  'timeout_member',
  'untimeout_s_bob',
  'leave_server',
  'poll',
  'embed',
  'switch_account',
  'manage_accounts',
  'mark_all_read',
  'mark_dms_read',
  'start_dm',
  'create_server',
  'add_instance',
  'join_server',
  'palette_help',
  'logout',
  'friends',
  'add_friends',
  'block',
  'accept_carol',
  'deny_carol',
  'unfriend_dave',
  'unblock_erin',
  'theme',
  'streamer',
  'avatars',
  'typing',
  'animations',
  'motion',
  'profanity',
  'spoilers',
  'appear_offline',
  'settings_settings',
  'settings_profile',
  'security.open',
  'apps.connected',
  'settings_general',
  'settings_notifications',
  'settings_network',
  'settings_privacy',
  'settings_social',
  'settings_sync',
  'settings_palette',
  'settings_information',
]
const DM_IDS = ['call', 'video_call', 'close_dm'] // view: DM with bob
const VOICE_IDS = ['hangup', 'leave_voice', 'mute_mic', 'deafen'] // with s.call and s.voice set
const MUTED_IDS = ['unmute_here', 'unmute_server']
const SELECTION_IDS = [
  'selection_select_all',
  'selection_clear',
  'selection_copy_text',
  'selection_copy_links',
  'selection_forward',
  'selection_export_text',
  'selection_export_json',
  'selection_export_archive',
  'selection_select_mine',
  'selection_exit',
]

const selectHint = shortcutLabel('Mod+Shift+S')
const binds = defaultBinds()
const LOOKS = [
  ['home', 'Go home', 'navigation', 'House', '', '', ''],
  ['letters', 'Open Letters', 'navigation', 'Mail', '', '', ''],
  ['new_letter', 'New letter', 'commands', 'MailPlus', '', '', ''],
  ['browse_servers', 'Browse servers', 'navigation', 'LayoutGrid', '', '', ''],
  ['inbox', 'Open inbox', 'commands', 'Inbox', '', '', ''],
  ['mark_read_here', 'Mark #general as read', 'commands', 'Check', '', '', ''],
  ['jump_unread', 'Jump to first unread', 'commands', 'AtSign', '', '', ''],
  ['jump_present', 'Jump to present', 'commands', 'CheckCheck', '', '', ''],
  ['select', 'Select messages', 'commands', 'SquareCheck', '', selectHint, ''],
  ['pins', 'Show pinned messages', 'commands', 'Pin', '', '', ''],
  ['open_threads', 'Show threads', 'commands', 'MessagesSquare', '', '', ''],
  ['copy_link_here', 'Copy Channel Link', 'commands', 'Link', '', '', ''],
  ['search_channel', 'Search messages on the server', 'commands', 'Search', '', '', ''],
  ['jump_date', 'Jump to date', 'commands', 'FileClock', '', '', ''],
  ['mute_here', 'Mute #general', 'commands', 'BellOff', '', '', ''],
  ['level_here', 'Notification level for #general', 'commands', 'Bell', '', '', ''],
  ['mark_server_read', 'Mark this server as read', 'commands', 'Check', '', '', ''],
  ['mute_server', 'Mute this server', 'commands', 'BellOff', '', '', ''],
  ['level_server', 'Notification level for this server', 'commands', 'Bell', '', '', ''],
  ['server_settings', 'Server settings', 'settings', 'Settings', '', '', ''],
  ['audit_log', 'Open audit log', 'commands', 'FileClock', '', '', ''],
  ['webhooks', 'Manage webhooks', 'commands', 'Webhook', '', '', ''],
  ['timeout_member', 'Time out a member', 'commands', 'Timer', '', '', 'danger'],
  ['untimeout_s_bob', 'Remove timeout: Bob', 'commands', 'TimerOff', '', '', 'name'],
  ['leave_server', 'Leave this server', 'commands', 'LogOut', '', '', 'danger'],
  ['poll', 'Create poll', 'commands', 'ChartColumn', '', '', ''],
  ['embed', 'Create embed', 'commands', 'PanelTop', '', '', ''],
  [
    'switch_account',
    'Switch account',
    'navigation',
    'Command',
    '',
    bindLabel(binds.accounts[0]),
    '',
  ],
  ['manage_accounts', 'Manage accounts', 'commands', 'Command', '', '', ''],
  ['mark_all_read', 'Mark everything as read', 'commands', 'CheckCheck', '', 'Shift+Escape', ''],
  ['mark_dms_read', 'Mark all DMs as read', 'commands', 'Check', '', '', ''],
  ['start_dm', 'Start a DM', 'commands', 'MessageSquare', '', '', ''],
  ['create_server', 'Create a server', 'commands', 'Plus', '', '', ''],
  ['add_instance', 'Add an instance', 'commands', 'Plus', '', '', ''],
  ['join_server', 'Join a server', 'commands', 'Plus', '', '', ''],
  ['palette_help', 'Palette help', 'help', 'Command', '', '', 'keepOpen'],
  ['logout', 'Log out', 'commands', 'LogOut', '', '', 'danger'],
  ['friends', 'Open friends', 'friends', 'Users', '', '', ''],
  ['add_friends', 'Add friends', 'friends', 'UserPlus', '', '', ''],
  ['block', 'Block someone', 'friends', 'Ban', '', '', 'danger'],
  [
    'accept_carol',
    'Accept friend request: Carol',
    'friends',
    'UserPlus',
    '@carol',
    '',
    'name subtitleName',
  ],
  [
    'deny_carol',
    'Deny friend request: Carol',
    'friends',
    'UserMinus',
    '@carol',
    '',
    'name subtitleName',
  ],
  [
    'unfriend_dave',
    'Remove friend: Dave',
    'friends',
    'UserMinus',
    '@dave',
    '',
    'danger name subtitleName',
  ],
  ['unblock_erin', 'Unblock Erin', 'friends', 'ShieldOff', '@erin', '', 'name subtitleName'],
  ['theme', 'Switch to light theme', 'settings', 'Moon', '', '', ''],
  ['streamer', 'Turn on streamer mode', 'settings', 'EyeOff', '', '', ''],
  ['avatars', 'Profile pictures', 'settings', 'CircleUserRound', 'Show profile pictures', '', ''],
  ['typing', 'Turn off typing indicators', 'settings', 'Type', '', '', ''],
  ['animations', 'Turn on animations', 'settings', 'Sparkles', '', '', ''],
  ['motion', 'Motion', 'settings', 'Sparkles', 'Follow my device', '', ''],
  ['profanity', 'Turn off the profanity filter', 'settings', 'EyeOff', '', '', ''],
  ['spoilers', 'Always show spoilers', 'settings', 'Eye', '', '', ''],
  ['appear_offline', 'Appear offline', 'settings', 'EyeOff', '', '', ''],
  ['settings_settings', 'Open settings', 'settings', 'Settings', '', '', ''],
  ['settings_profile', 'Settings: Profile', 'settings', 'UserRound', '', '', ''],
  ['security.open', 'Open security settings', 'settings', 'MonitorSmartphone', '', '', ''],
  ['apps.connected', 'Open connected applications', 'settings', 'Blocks', '', '', ''],
  ['settings_general', 'Settings: General', 'settings', 'SlidersHorizontal', '', '', ''],
  ['settings_notifications', 'Settings: Notifications', 'settings', 'Bell', '', '', ''],
  ['settings_network', 'Settings: Network', 'settings', 'Globe', '', '', ''],
  ['settings_privacy', 'Settings: Privacy', 'settings', 'ShieldOff', '', '', ''],
  ['settings_social', 'Posts and feeds settings', 'settings', 'Newspaper', '', '', ''],
  ['settings_sync', 'Settings: Sync config', 'settings', 'Copy', '', '', ''],
  ['settings_palette', 'Settings: Command palette', 'settings', 'Command', '', '', ''],
  ['settings_information', 'Settings: About and help', 'settings', 'Info', '', '', ''],
  ['apps.preview', 'App previews', 'commands', '', '', '', ''],
  ['server_copy_link', 'Copy Server Link', 'commands', 'Link', '', '', ''],
  ['scheduled_open', 'Scheduled messages', 'navigation', 'CalendarClock', '', '', ''],
  ['remind', 'Remind me in', 'commands', 'AlarmClock', '', '', ''],
]
const OTHER_LOOKS: Record<string, string[][]> = {
  dmState: [
    ['mark_read_here', 'Mark this DM as read', 'commands', 'Check', '', '', ''],
    ['copy_link_here', 'Copy DM Link', 'commands', 'Link', '', '', ''],
    ['mute_here', 'Mute this DM', 'commands', 'BellOff', '', '', ''],
    ['level_here', 'Notification level for this DM', 'commands', 'Bell', '', '', ''],
    ['call', 'Call Bobby', 'commands', 'Phone', '', '', 'name'],
    ['video_call', 'Video call Bobby', 'commands', 'Video', '', '', 'name'],
    ['close_dm', 'Close this DM', 'commands', 'X', '', '', ''],
  ],
  voiceState: [
    ['untimeout_s_bob', 'Remove timeout: Bobby', 'commands', 'TimerOff', '', '', 'name'],
    ['hangup', 'Leave call', 'commands', 'Phone', '', '', 'danger'],
    ['leave_voice', 'Leave voice channel', 'commands', 'Phone', '', '', 'danger'],
    ['mute_mic', 'Toggle microphone', 'commands', 'Phone', '', bindLabel(binds.toggleMute[0]), ''],
    ['deafen', 'Toggle deafen', 'commands', 'Phone', '', bindLabel(binds.toggleDeafen[0]), ''],
  ],
  mutedState: [
    ['unmute_here', 'Unmute this channel', 'commands', 'Bell', '', '', ''],
    ['unmute_server', 'Unmute this server', 'commands', 'Bell', '', '', ''],
    ['theme', 'Switch to dark theme', 'settings', 'Moon', '', '', ''],
    ['streamer', 'Turn off streamer mode', 'settings', 'Eye', '', '', ''],
    ['avatars', 'Profile pictures', 'settings', 'CircleUserRound', 'Show profile pictures', '', ''],
    ['typing', 'Turn on typing indicators', 'settings', 'Type', '', '', ''],
    ['animations', 'Turn off animations', 'settings', 'Sparkles', '', '', ''],
    ['animation_style', 'Use lively animations', 'settings', 'Sparkles', '', '', ''],
    ['motion', 'Motion', 'settings', 'Sparkles', 'Follow my device', '', ''],
    ['profanity', 'Turn on the profanity filter', 'settings', 'EyeOff', '', '', ''],
    ['spoilers', 'Show spoilers on click', 'settings', 'Eye', '', '', ''],
    ['appear_offline', 'Stop appearing offline', 'settings', 'EyeOff', '', '', ''],
  ],
  unloadedState: [
    ['mark_read_here', 'Mark this conversation as read', 'commands', 'Check', '', '', ''],
    ['copy_link_here', 'Copy Channel Link', 'commands', 'Link', '', '', ''],
    ['mute_here', 'Mute this conversation', 'commands', 'BellOff', '', '', ''],
    ['level_here', 'Notification level for this conversation', 'commands', 'Bell', '', '', ''],
  ],
  selectionState: [
    ['selection_select_all', 'Select all', 'selection', 'CheckCheck', '', '', ''],
    ['selection_clear', 'Clear', 'selection', 'SquareDashed', '', '', ''],
    ['selection_copy_text', 'Copy text', 'selection', 'Copy', '', '', ''],
    ['selection_copy_links', 'Copy links', 'selection', 'Link', '', '', ''],
    ['selection_forward', 'Forward', 'selection', 'Forward', '', '', ''],
    ['selection_export_text', 'Export as text', 'selection', 'Download', '', '', ''],
    ['selection_export_json', 'Export as JSON', 'selection', 'FileBraces', '', '', ''],
    ['selection_export_archive', 'Export readable ZIP…', 'selection', 'FileArchive', '', '', ''],
    ['selection_select_mine', 'Select mine', 'selection', 'UserCheck', '', '', ''],
    ['selection_exit', 'Exit selection', 'selection', 'X', '', '', ''],
  ],
}
const KEYWORDS: Record<string, string[]> = {
  disappearing_timer: ['disappear', 'timer', 'expire', 'ephemeral'],
  scheduled_open: ['send later', 'schedule'],
  remind: ['reminder', 'remind me'],
  server_copy_link: ['copy', 'place', 'link', 'url'],
  thread_copy_link: ['copy', 'place', 'link', 'url'],
  unmute_here: ['notifications'],
  unmute_server: ['notifications'],
  inbox: ['notifications', 'mentions', 'pings'],
  letters: ['mail', 'mailbox', 'inbox', 'unread', 'drafts', 'sent', 'folders', 'email'],
  new_letter: ['compose', 'mail', 'write letter', 'send mail', 'email', 'new message'],
  browse_servers: ['joined', 'search', 'server browser', 'P2P'],
  mark_read_here: ['read', 'unread'],
  jump_present: ['latest', 'bottom'],
  select: ['bulk', 'delete', 'export'],
  open_threads: ['thread', 'replies'],
  copy_link_here: ['share', 'url'],
  jump_date: ['history', 'day'],
  mute_here: ['notifications', 'silence'],
  level_here: ['notify', 'mentions', 'all messages', 'nothing'],
  mute_server: ['notifications', 'silence'],
  level_server: ['notify', 'mentions', 'all messages', 'nothing'],
  webhooks: ['integrations', 'bots'],
  timeout_member: ['mute', 'moderation'],
  poll: ['vote', 'survey'],
  embed: ['card', 'rich'],
  start_dm: ['message', 'direct', 'chat'],
  join_server: ['invite'],
  palette_help: ['prefix', 'how'],
  logout: ['sign out'],
  add_friends: ['friend request', 'add friend'],
  theme: ['theme', 'appearance', 'dark', 'light'],
  streamer: ['blur', 'privacy'],
  avatars: ['avatar', 'pfp', 'identicon', 'color', 'appearance'],
  profanity: ['filter', 'mask'],
  animations: ['motion', 'appearance'],
  animation_style: ['motion', 'appearance', 'subtle', 'lively'],
  motion: ['animations', 'reduced', 'appearance'],
  appear_offline: ['status', 'invisible', 'presence'],
  settings_settings: ['preferences'],
  settings_profile: [
    'account',
    'account settings',
    'personal settings',
    'avatar',
    'password',
    'instance',
  ],
  'security.open': [
    'sessions',
    'devices',
    'sign out',
    'logged in',
    'IP address',
    'account security',
    'active sessions',
    'signed in devices',
  ],
  'apps.connected': [
    'oauth',
    'grants',
    'permissions',
    'activity',
    'apps',
    'connected apps',
    'manage apps',
    'app permissions',
    'revoke access',
  ],
  settings_general: [
    'shortcuts',
    'keybinds',
    'keyboard',
    'voice',
    'video',
    'connection',
    'microphone',
    'camera',
  ],
  settings_notifications: [
    'preferences',
    'alerts',
    'mute',
    'unmute',
    'mute notifications',
    'muting',
    'muted channels',
    'muted servers',
    'muted DMs',
    'notification level',
  ],
  settings_network: ['proxy', 'relay', 'IP address', 'WebRTC'],
  settings_privacy: [
    'preferences',
    'direct messages',
    'friend requests',
    'who can message me',
    'blocked users',
    'blocked accounts',
    'block list',
    'unblock',
    'link previews',
    'photo metadata',
  ],
  settings_social: [
    'posts',
    'feeds',
    'social settings',
    'feed preferences',
    'timeline preferences',
    'timeline settings',
    'feed order',
    'chronological',
    'newest first',
    'ranking',
    'personalized ranking',
    'for you settings',
    'recommendations',
    'guest viewing',
    'guest access',
    'guest posts',
    'post privacy',
    'post visibility',
    'public posts',
    'RSS',
    'ActivityPub',
    'ActivityPub settings',
    'manage ActivityPub connections',
    'fediverse',
    'Mastodon',
    'muted accounts',
    'media settings',
    'post media',
    'post notifications',
  ],
  settings_sync: ['preferences'],
  settings_palette: [
    'preferences',
    'quick search',
    'search index',
    'clear index',
    'recent commands',
    'palette history',
  ],
  settings_information: ['help', 'documentation'],
}
const ORDER: Record<string, string> = {
  channelState: [
    'home letters new_letter browse_servers inbox mark_read_here jump_unread jump_present select pins open_threads copy_link_here',
    'search_channel jump_date mute_here level_here mark_server_read mute_server level_server server_settings',
    'audit_log webhooks timeout_member untimeout_s_bob leave_server poll embed switch_account manage_accounts mark_all_read mark_dms_read',
    'start_dm create_server add_instance join_server palette_help logout friends add_friends block',
    'accept_carol deny_carol unfriend_dave unblock_erin theme streamer avatars typing animations motion profanity',
    'spoilers appear_offline settings_settings settings_profile security.open apps.connected settings_general settings_notifications settings_network settings_privacy settings_social settings_sync settings_palette settings_information apps.preview',
    'server_copy_link scheduled_open remind',
  ].join(' '),
  dmState: [
    'home letters new_letter browse_servers inbox mark_read_here jump_unread jump_present select pins open_threads copy_link_here',
    'mute_here level_here poll embed call video_call close_dm switch_account manage_accounts mark_all_read mark_dms_read',
    'start_dm create_server add_instance join_server palette_help logout friends add_friends block',
    'accept_carol deny_carol unfriend_dave unblock_erin theme streamer avatars typing animations motion profanity',
    'spoilers appear_offline settings_settings settings_profile security.open apps.connected settings_general settings_notifications settings_network settings_privacy settings_social settings_sync settings_palette settings_information',
    'disappearing_timer scheduled_open remind',
  ].join(' '),
  homeState: [
    'letters new_letter browse_servers inbox switch_account manage_accounts mark_all_read mark_dms_read start_dm create_server add_instance join_server palette_help logout',
    'friends add_friends block accept_carol deny_carol unfriend_dave unblock_erin theme',
    'streamer avatars typing animations motion profanity spoilers appear_offline settings_settings settings_profile security.open apps.connected settings_general settings_notifications settings_network settings_privacy settings_social',
    'settings_sync settings_palette settings_information',
    'scheduled_open remind',
  ].join(' '),
  guestState: [
    'home mark_read_here jump_unread jump_present select pins open_threads copy_link_here search_channel',
    'jump_date mute_here level_here mark_server_read mute_server level_server switch_account manage_accounts add_instance join_server palette_help',
    'theme streamer avatars typing animations motion profanity spoilers settings_settings settings_profile settings_general settings_notifications settings_network settings_sync',
    'settings_palette settings_information',
    'server_copy_link',
  ].join(' '),
  signedOutState: [
    'home switch_account manage_accounts add_instance join_server palette_help theme streamer avatars settings_settings settings_profile settings_general settings_notifications settings_network settings_sync',
    'settings_palette settings_information',
  ].join(' '),
  mutedState: [
    'home browse_servers inbox mark_read_here jump_unread jump_present select pins open_threads copy_link_here',
    'search_channel jump_date unmute_here level_here mark_server_read unmute_server level_server server_settings',
    'audit_log webhooks timeout_member untimeout_s_bob poll embed switch_account manage_accounts mark_all_read mark_dms_read start_dm',
    'create_server add_instance join_server palette_help logout friends add_friends block accept_carol',
    'deny_carol unfriend_dave unblock_erin theme streamer avatars typing animations animation_style motion profanity spoilers',
    'appear_offline settings_settings settings_profile security.open apps.connected settings_general settings_notifications settings_network settings_privacy settings_social settings_sync settings_palette settings_information',
    'server_copy_link scheduled_open remind',
  ].join(' '),
}
const RUNS: Record<string, Record<string, unknown[]>> = {
  channelState: {
    home: [['goHome']],
    browse_servers: [['goHome', 'servers']],
    inbox: [['setInboxOpen', true]],
    mark_read_here: [['markScopesRead', ['c1']]],
    jump_unread: [['jumpToUnread']],
    jump_present: [['jumpToPresent', 'c1']],
    select: [['startSelection', 'c1']],
    pins: [['openPins']],
    open_threads: [['openThreads']],
    copy_link_here: [
      ['copyPlaceClip', '/s/s/1/'],
      ['copyText', 'ORIGIN/s/s/1/'],
      ['actionToast', 'Link copied'],
    ],
    search_channel: [['openSearch']],
    jump_date: [
      ['api.search', { server: 's', channel_id: 1, before_ts: 1738367999 }],
      ['jumpTo', 'c1', 2, true],
    ],
    mute_here: [['muteScope', { kind: 'channel', id: 1, server: 's' }, 'forever']],
    level_here: [['setNotifyLevel', { kind: 'channel', id: 1, server: 's' }, null]],
    mark_server_read: [['markServerRead', 's']],
    mute_server: [['muteScope', { kind: 'server', name: 's' }, 'forever']],
    level_server: [['setNotifyLevel', { kind: 'server', name: 's' }, null]],
    server_settings: [['openDialog', { kind: 'server_settings', server: 's' }]],
    audit_log: [['openDialog', { kind: 'audit_log', server: 's' }]],
    webhooks: [['openDialog', { kind: 'webhooks', server: 's' }]],
    timeout_member: [
      [
        'openDialog',
        { kind: 'timeout', place: 'hostedServer:s', who: 'bob', known: 'user:bob:Bob' },
      ],
    ],
    untimeout_s_bob: [['removeTimeout', 's', 'bob']],
    leave_server: [
      [
        'askConfirm',
        {
          title: 'Leave Server',
          body: 'Leave this server? You can join it again later.',
          confirm: 'Leave',
        },
      ],
      ['leaveServer', 's'],
    ],
    poll: [['poll', { kind: 'channel', id: 1 }]],
    switch_account: [['openDialog', { kind: 'account_switcher' }]],
    manage_accounts: [['openDialog', { kind: 'account_switcher', manage: true }]],
    add_instance: [['openDialog', { kind: 'add_instance' }]],
    mark_all_read: [['askMarkAllRead', { pending: false, mark: 'fn' }]],
    mark_dms_read: [['markDmsRead']],
    start_dm: [['startDm', 'bob']],
    create_server: [['openDialog', { kind: 'add_server', tab: 'create' }]],
    join_server: [['openDialog', { kind: 'add_server', tab: 'join', join: 'foo' }]],
    palette_help: [['palette', '?']],
    logout: [
      [
        'askConfirm',
        { title: 'Log out', body: 'Log out of this account on this device?', confirm: 'Log out' },
      ],
      ['logout'],
    ],
    friends: [['openFriends']],
    add_friends: [['askAddFriends', ['carol', 'dave']]],
    block: [['askBlock', 'user:bob:Bob']],
    accept_carol: [['acceptFriend', 'user:carol:Carol']],
    deny_carol: [['denyFriend', 'carol']],
    unfriend_dave: [['askRemoveFriend', 'user:dave:Dave']],
    unblock_erin: [['unblockUser', 'erin', 'Erin']],
    theme: [['setTheme', 'light']],
    streamer: [['setStreamer', true]],
    avatars: [['setAvatarMode', 'color']],
    typing: [['setTypingOn', false]],
    animations: [['setAnim', { on: true, motion: 'device', style: 'subtle', custom: {} }]],
    motion: [['setAnim', { on: false, motion: 'always', style: 'subtle', custom: {} }]],
    profanity: [['setProfanityOn', false]],
    spoilers: [['setShowSpoilers', 'always']],
    appear_offline: [['setAppearOffline', true]],
    settings_settings: [['openDialog', { kind: 'settings' }]],
    settings_profile: [['openDialog', { kind: 'settings', section: 'profile' }]],
    'security.open': [['openDialog', { kind: 'settings', section: 'security' }]],
    'apps.connected': [['openDialog', { kind: 'settings', section: 'applications' }]],
    settings_general: [['openDialog', { kind: 'settings', section: 'general' }]],
    settings_notifications: [['openDialog', { kind: 'settings', section: 'notifications' }]],
    settings_network: [['openDialog', { kind: 'settings', section: 'network' }]],
    settings_privacy: [['openDialog', { kind: 'settings', section: 'privacy' }]],
    settings_social: [['openDialog', { kind: 'settings', section: 'social' }]],
    settings_sync: [['openDialog', { kind: 'settings', section: 'sync' }]],
    settings_palette: [['openDialog', { kind: 'settings', section: 'palette' }]],
    settings_information: [['openDialog', { kind: 'settings', section: 'information' }]],
  },
  dmState: {
    mark_read_here: [['markScopesRead', ['d9']]],
    copy_link_here: [
      ['copyPlaceClip', '/dm/9/'],
      ['copyText', 'ORIGIN/dm/9/'],
      ['actionToast', 'Link copied'],
    ],
    mute_here: [['muteScope', { kind: 'dm', id: 9 }, 'forever']],
    poll: [['poll', { kind: 'dm', id: 9 }]],
    call: [['startCall', 9, false]],
    video_call: [['startCall', 9, true]],
    close_dm: [['closeDm', 9]],
  },
  voiceState: {
    hangup: [['hangupCall']],
    leave_voice: [['leaveVoice']],
    mute_mic: [['toggleMute']],
    deafen: [['toggleDeafen']],
  },
  mutedState: {
    unmute_here: [['muteScope', { kind: 'channel', id: 1, server: 's' }, null]],
    unmute_server: [['muteScope', { kind: 'server', name: 's' }, null]],
    theme: [['setTheme', 'dark']],
    streamer: [['setStreamer', false]],
    avatars: [['setAvatarMode', 'color']],
    typing: [['setTypingOn', true]],
    animations: [['setAnim', { on: false, motion: 'device', style: 'subtle', custom: {} }]],
    motion: [['setAnim', { on: true, motion: 'always', style: 'subtle', custom: {} }]],
    animation_style: [['setAnim', { on: true, motion: 'device', style: 'lively', custom: {} }]],
    profanity: [['setProfanityOn', true]],
    spoilers: [['setShowSpoilers', 'click']],
    appear_offline: [['setAppearOffline', false]],
  },
  selectionState: {
    selection_select_all: [['selectAllMessages']],
    selection_clear: [['clearSelection']],
    selection_copy_text: [['copySelectionText']],
    selection_copy_links: [['copySelectionLinks']],
    selection_forward: [['forwardSelection']],
    selection_export_text: [['exportSelection', 'text']],
    selection_export_json: [['exportSelection', 'json']],
    selection_select_mine: [['selectAuthorMessages', 'alice']],
    selection_exit: [['exitSelection']],
  },
  threadState: {
    mark_read_here: [['markScopesRead', ['t2']]],
    jump_present: [['jumpToPresent', 't2']],
    select: [['startSelection', 't2']],
    poll: [['poll', { kind: 'thread', id: 2 }]],
  },
  unloadedState: {
    mark_read_here: [['markScopesRead', ['c77']]],
    mute_here: [['muteScope', { kind: 'channel', id: 77, server: 'x' }, 'forever']],
    level_here: [['setNotifyLevel', { kind: 'channel', id: 77, server: 'x' }, null]],
    mark_server_read: [['markServerRead', 'x']],
  },
}

const flagsOf = (r: PaletteCommand) =>
  (['danger', 'name', 'subtitleName', 'keepOpen'] as const).filter(k => r[k]).join(' ')

const look = (r: PaletteCommand) => [
  r.id,
  r.title,
  r.group,
  r.icon?.displayName ?? '',
  r.subtitle ?? '',
  r.hint ?? '',
  flagsOf(r),
]

const SAMPLES: Record<string, string> = {
  'Date, YYYY-MM-DD': '2025-01-31',
  'Usernames, separated by spaces': 'carol @Dave',
  'Server name (or leave empty)': ' Foo ',
  Username: ' @Bob ',
}

const sample = (r: PaletteCommand) =>
  !r.arg ? undefined : r.arg.choices ? r.arg.choices.at(-1)?.value : SAMPLES[r.arg.placeholder]

const plain = (x: unknown): unknown => {
  const origin = shareOrigin(undefined, undefined, home)
  return JSON.parse(
    JSON.stringify(x, (_k, v: unknown) => {
      if (typeof v === 'function') return 'fn'
      if (v instanceof HostedServer) return v.id
      if (typeof v === 'string' && origin && v.startsWith(origin))
        return `ORIGIN${v.slice(origin.length)}`
      if (v && typeof v === 'object' && 'username' in v && 'display_name' in v)
        return `user:${String(v.username)}:${String(v.display_name)}`
      return v
    })
  )
}

// Runs each row once with every store action recorded instead of done; a confirm is accepted.
const runAll = async (make: () => RChatState, want: string[]) => {
  const out: Record<string, unknown> = {}
  for (const id of want) {
    make()
    const calls: unknown[][] = []
    const record =
      (k: string) =>
      (...a: unknown[]) => {
        while (a.length && a.at(-1) === undefined) a.pop()
        if (k !== 'askConfirm') return void calls.push([k, ...a])
        const { title, body, confirm, action } = a[0] as ConfirmRequest
        calls.push([k, { title, body, confirm }])
        action('')
      }
    useStore.setState(Object.fromEntries(Object.keys(real).map(k => [k, record(k)])))
    setSharing({ ...realSharing, copyText: async t => (calls.push(['copyText', t]), true) })
    api.search = (async (p: unknown) => {
      calls.push(['api.search', p])
      return { items: [{ message: msg(2) }], more: false }
    }) as unknown as typeof api.search
    usePaletteUi.setState({ open: false, text: '', poll: null })
    const row = rows().find(r => r.id === id)
    if (!row) {
      out[id] = 'missing'
      continue
    }
    const lastToast = client.toasts.store.getState()[0]?.id
    await row.run(sample(row))
    await drain()
    const toast = client.toasts.store.getState()[0]
    if (toast && toast.id !== lastToast) calls.push(['actionToast', toast.text])
    const ui = usePaletteUi.getState()
    if (ui.poll) calls.push(['poll', ui.poll.target])
    if (ui.open) calls.push(['palette', ui.text])
    out[id] = plain(calls)
  }
  return out
}

test('every pinned palette command id is offered (usage counts key on them)', () => {
  expect(IDS.filter(id => !ids(channelState()).includes(id))).toEqual([])
  expect(DM_IDS.filter(id => !ids(dmState()).includes(id))).toEqual([])
  expect(VOICE_IDS.filter(id => !ids(voiceState()).includes(id))).toEqual([])
  expect(MUTED_IDS.filter(id => !ids(mutedState()).includes(id))).toEqual([])
  expect(SELECTION_IDS.filter(id => !ids(selectionState()).includes(id))).toEqual([])
})

test('titles, hints and danger of the rows', () => {
  const byId = rowsById(channelState())
  expect(byId.mark_read_here.title).toBe('Mark #general as read')
  expect(byId.select.hint).toBe(selectHint)
  expect(byId.mark_all_read.hint).toBe('Shift+Escape')
  expect(byId.untimeout_s_bob).toMatchObject({ title: 'Remove timeout: Bob', name: true })
  expect(byId.leave_server.danger).toBe(true)
  expect(rowsById(dmState()).call.title).toBe('Call Bobby')
})

test('rows come in the pinned order in each state', () => {
  for (const [name, want] of Object.entries(ORDER))
    expect([name, order(STATES[name]())]).toEqual([name, want])
  const channel = ORDER.channelState.split(' ')
  const dm = ORDER.dmState.split(' ')
  const without = (list: string[], ...drop: string[]) =>
    list.filter(id => !drop.includes(id)).join(' ')
  const mod = ['server_settings', 'audit_log', 'webhooks', 'timeout_member', 'untimeout_s_bob']
  expect(order(threadState())).toBe(
    ORDER.channelState.replace('server_copy_link', 'server_copy_link thread_copy_link')
  )
  expect(order(voiceChannelState())).toBe(
    without(channel, 'open_threads', 'search_channel', 'jump_date', 'poll', 'embed')
  )
  expect(order(readOnlyState())).toBe(without(channel, 'poll', 'embed'))
  expect(order(lobbyState())).toBe(without(channel, ...mod, 'leave_server'))
  expect(order(unloadedState())).toBe(
    without(
      channel,
      'search_channel',
      'jump_date',
      ...mod,
      'leave_server',
      'poll',
      'embed',
      'apps.preview'
    )
  )
  expect(order(selfDmState())).toBe(without(dm, 'call', 'video_call', 'close_dm'))
  expect(order(blockedDmState())).toBe(without(dm, 'call', 'video_call'))
  expect(order(awayState())).toBe(`home ${ORDER.homeState}`)
  expect(order(selectionState())).toBe([...SELECTION_IDS, without(channel, 'select')].join(' '))
  expect(order(voiceState())).toBe(
    channel.flatMap(id => (id === 'manage_accounts' ? [id, ...VOICE_IDS] : [id])).join(' ')
  )
})

test('rows have the pinned titles, groups, icons, subtitles, hints and flags', () => {
  expect(rows(channelState()).map(look)).toEqual(LOOKS)
  for (const [name, want] of Object.entries(OTHER_LOOKS)) {
    const got = rowsById(STATES[name]())
    expect([name, want.map(w => look(got[w[0]]))]).toEqual([name, want])
  }
})

test('keywords are the pinned terms; a contextual title adds only its static name', () => {
  for (const make of Object.values(STATES))
    for (const r of rows(make())) {
      const a = actionById(r.action ?? '')
      const pinned = KEYWORDS[r.id] ?? (r.group === 'selection' ? ['selected', 'messages'] : [])
      const extra = r.id === r.action && a && a.title !== r.title ? [a.title] : []
      expect([r.id, r.keywords ?? []]).toEqual([r.id, [...pinned, ...extra]])
    }
})

test('arguments: choices, checks and typed forms', () => {
  const byId = rowsById(channelState())
  const choices = (id: string) => byId[id].arg?.choices?.map(c => [c.value, c.label])
  const checks = (id: string) =>
    ['', 'bob', '@bob', 'a b', '2025-01-31', '2025-02-30'].map(t => byId[id].arg?.check?.(t))
  const parses = (id: string) =>
    ['add friends ann bob', 'dm @bob', 'join foo', 'block @erin', 'x'].map(t => byId[id].parse?.(t))
  const mute = [
    ['900000', '15 minutes'],
    ['3600000', '1 hour'],
    ['10800000', '3 hours'],
    ['28800000', '8 hours'],
    ['86400000', '24 hours'],
    ['forever', 'Until I turn it back on'],
  ]
  const level = [
    ['all', 'All messages'],
    ['mentions', 'Only @mentions'],
    ['nothing', 'Nothing'],
    ['default', 'Default'],
  ]
  expect([choices('mute_here'), choices('mute_server')]).toEqual([mute, mute])
  expect([choices('level_here'), choices('level_server')]).toEqual([level, level])
  expect(byId.mute_here.arg?.placeholder).toBe('For how long')
  expect(byId.level_here.arg?.placeholder).toBe('Notify me about')
  const name = ['Type a username', null, null, 'Type a username', null, null]
  expect([checks('timeout_member'), checks('start_dm'), checks('block')]).toEqual([
    name,
    name,
    name,
  ])
  expect(checks('add_friends')).toEqual([
    'Type at least one username',
    null,
    null,
    null,
    null,
    null,
  ])
  const date = 'Use a date like 2025-01-31'
  expect(checks('jump_date')).toEqual([date, date, date, date, null, null])
  expect(byId.join_server.arg).toEqual({ placeholder: 'Server name (or leave empty)' })
  expect([parses('start_dm'), parses('join_server'), parses('block')]).toEqual([
    [null, 'bob', null, null, null],
    [null, null, 'foo', null, null],
    [null, null, null, 'erin', null],
  ])
  expect(parses('add_friends')).toEqual(['ann bob', null, null, null, null])
  expect(byId.poll.slash).toBe('poll')
})

test('the Join command preserves private codes and canonicalizes server names', async () => {
  selectionState()
  const join = rows().find(row => row.id === 'join_server')!
  for (const [input, expected] of [
    ['rci1.AbC-_9', 'rci1.AbC-_9'],
    ['rcp1.ZxY-123_', 'rcp1.ZxY-123_'],
    ['Garden', 'garden'],
  ]) {
    await join.run(join.parse!('join ' + input)!)
    expect(useStore.getState().activeDialog).toEqual({
      kind: 'add_server',
      tab: 'join',
      join: expected,
    })
  }
})

test('each row makes the pinned store calls, confirms included', async () => {
  for (const [name, want] of Object.entries(RUNS))
    expect([name, await runAll(STATES[name], Object.keys(want))]).toEqual([name, want])
})

test('the palette lists the registry: > shows the same commands', () => {
  const ctx: ResultCtx = {
    usage: {},
    now: 1,
    index: null,
    visible: () => true,
    ops: null,
    history: [],
    recents: [],
    mask: t => t,
  }
  const shown = flatItems(buildSections(selectionState(), '>', ctx)).map(i => i.id)
  expect(shown).toEqual(paletteCommands(paletteCtx(selectionState())).map(r => r.id))
})

test('registerAppActions is idempotent', () => {
  const before = allActions().length
  const err = console.error
  const logged: unknown[] = []
  console.error = (...a: unknown[]) => void logged.push(a)
  registerAppActions()
  console.error = err
  expect([allActions().length, logged]).toEqual([before, []])
  expect(before).toBeGreaterThan(40)
})

const m5: Target = { kind: 'message', message: msg(5), list: 'c1' }

test('expand: a row per entry, `<id>_<key>`, in the palette and in the menus the action joins', async () => {
  const got: Args[] = []
  const off = defineAction({
    id: 't_route',
    title: 'Route',
    scope: 'voice',
    icon: Copy,
    targets: ['message'],
    available: () => true,
    run: (_c, a) => void got.push(a),
    expand: () => [
      {
        key: 'a',
        label: unnamed('Relay A'),
        subtitle: 'a.example',
        checked: true,
        radio: true,
        args: { relay: 'a' },
      },
      {
        key: 'b',
        label: unnamed('Relay B'),
        icon: Trash2,
        danger: true,
        name: true,
        args: { relay: 'b' },
      },
    ],
  })
  const st = useStore.getState()
  const found = paletteCommands(ctxFor(st, m5, 'palette')).filter(r => r.action === 't_route')
  expect(found.map(r => [r.id, r.title, r.subtitle, r.icon, r.danger, r.name])).toEqual([
    ['t_route_a', 'Relay A', 'a.example', Copy, undefined, undefined],
    ['t_route_b', 'Relay B', undefined, Trash2, true, true],
  ])
  // The app's own message actions join this menu too.
  const relays = () => menuItems(ctxFor(st, m5, 'menu')).filter(i => i.label.startsWith('Relay'))
  const menu = relays()
  expect(menu.map(i => [i.label, i.subtitle, i.checked, i.radio, i.danger, i.icon])).toEqual([
    ['Relay A', 'a.example', true, true, undefined, Copy],
    ['Relay B', undefined, undefined, undefined, true, Trash2],
  ])
  await found[1].run()
  menu[0].action?.()
  await drain()
  expect(got).toEqual([{ relay: 'b' }, { relay: 'a' }])
  off()
  expect(relays()).toEqual([])
})

const gone = "That's no longer available"

test('an entry gone by the time its row runs runs nothing and says so', async () => {
  const got: Args[] = []
  const off = defineAction({
    id: 't_entry',
    title: 'Entry',
    scope: 'global',
    available: () => true,
    run: (_c, a) => void got.push(a),
    expand: ({ s }) =>
      Object.keys(s.timeouts.s ?? {}).map(key => ({ key, label: notAName(key), args: { key } })),
  })
  const until = { ends: Date.now() + HOUR, reason: null }
  reset({ timeouts: { s: { bob: until, carol: until } } })
  const [bob, carol] = rows().filter(r => r.action === 't_entry')
  useStore.setState({ timeouts: { s: { carol: until } } })
  await bob.run()
  expect(got).toEqual([])
  expect(useStore.getState().toast?.text).toBe(gone)
  await carol.run()
  expect(got).toEqual([{ key: 'carol' }])
  off()
})

const recordPeople = () => {
  const calls: unknown[][] = []
  const record =
    (k: string) =>
    (...a: unknown[]) =>
      void calls.push([k, ...a])
  const people = ['removeTimeout', 'acceptFriend', 'denyFriend', 'askRemoveFriend', 'unblockUser']
  useStore.setState(Object.fromEntries(people.map(k => [k, record(k)])))
  return calls
}

test('a person or timeout gone before its row runs is left alone', async () => {
  const st = channelState()
  const calls = recordPeople()
  const stale = rowsById(st)
  useStore.setState({
    timeouts: {},
    incomingRequests: paged([]),
    friends: paged([]),
    blockList: paged([]),
  })
  for (const id of [
    'untimeout_s_bob',
    'accept_carol',
    'deny_carol',
    'unfriend_dave',
    'unblock_erin',
  ]) {
    useStore.setState({ toast: null })
    await stale[id].run()
    await drain()
    expect([id, useStore.getState().toast?.text]).toEqual([id, gone])
  }
  expect(calls).toEqual([])
})

test('a per-person action run by id acts only on a listed entry', async () => {
  const until = { ends: Date.now() + HOUR, reason: null }
  reset({ timeouts: { s: { bob: until }, x: { bob: until } } })
  const calls = recordPeople()
  const ctx = () => paletteCtx(useStore.getState())
  const none: Args[] = [
    {},
    { user: 'zed' },
    { server: 's' },
    { user: 'bob' },
    { server: 's', user: 'zed' },
    { server: 'x', user: 'bob' },
    { server: 's', user: 'constructor' },
  ]
  for (const id of ['untimeout', 'accept', 'deny', 'unfriend', 'unblock'])
    for (const args of none) await runAction(id, ctx(), args)
  await drain()
  expect(calls).toEqual([])
  await runAction('untimeout', ctx(), { server: 's', user: 'bob' })
  await runAction('accept', ctx(), { user: 'carol' })
  await runAction('deny', ctx(), { user: 'carol' })
  await runAction('unfriend', ctx(), { user: 'dave' })
  await runAction('unblock', ctx(), { user: 'erin' })
  await drain()
  expect(plain(calls)).toEqual([
    ['removeTimeout', 's', 'bob'],
    ['acceptFriend', 'user:carol:Carol'],
    ['denyFriend', 'carol'],
    ['askRemoveFriend', 'user:dave:Dave'],
    ['unblockUser', 'erin', 'Erin'],
  ])
})

test('an untimeout run by id in a server named like a built-in acts only on a listed entry', async () => {
  const until = { ends: Date.now() + HOUR, reason: null }
  const ctor = 'constructor'
  reset({
    me: me('alice', {
      servers: [
        {
          name: ctor,
          display_name: 'Ctor',
          creator: null,
          is_admin: false,
          banner_color: null,
          icon_image: null,
          icon_kind: 'identicon' as const,
          name_color: null,
          profiles_mode: 'all' as const,
          timed_out_remaining: null,
          timed_out_until: null,
        },
      ],
    }),
    servers: {
      [ctor]: serverDetail(ctor, {
        channels: [
          {
            id: 1,
            name: 'general',
            kind: 'text',
            slowmode_seconds: 0,
            category_id: null,
            my_perms: null,
            topic: null,
          },
        ],
        roles: [role(1, '#f00', MOD)],
      }),
    },
    members: { [ctor]: paged([member('alice', { role_ids: [1] })]) },
    view: { kind: 'channel', server: ctor, channelId: 1 },
    timeouts: {},
  })
  const calls = recordPeople()
  const ctx = () => paletteCtx(useStore.getState())
  for (const user of ['name', 'length', 'prototype', 'constructor'])
    await runAction('untimeout', ctx(), { server: ctor, user })
  await drain()
  expect(calls).toEqual([])
  useStore.setState({ timeouts: { [ctor]: { bob: until } } })
  await runAction('untimeout', ctx(), { server: ctor, user: 'bob' })
  await drain()
  expect(plain(calls)).toEqual([['removeTimeout', ctor, 'bob']])
})

test('an expansion row whose id is taken keeps the first row', () => {
  const offA = defineAction({
    id: 't_dup',
    title: 'Dup',
    scope: 'global',
    available: () => true,
    run: () => {},
    expand: () => [{ key: 'x', label: unnamed('From expand') }],
  })
  const offB = defineAction({
    id: 't_dup_x',
    title: 'Plain',
    scope: 'global',
    available: () => true,
    run: () => {},
  })
  expect(
    rows()
      .filter(r => r.id === 't_dup_x')
      .map(r => r.title)
  ).toEqual(['From expand'])
  offA()
  offB()
})
