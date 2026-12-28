import { VIEWED_HISTORY_ENABLED } from './offline/availability'
// The entries of the settings nav, the rows search finds in them, and which entry a request to
// open settings lands on.

import { SNIPPETS_ENABLED } from './personal/availability'
import { SLOTS } from './motion/slots'
import type { SearchRow } from './settings_search'
import { HIDE_FLAGGED } from './guard_text'
import { socialRows } from './social_preferences'

// What the Customize rows of the Animations setting are called, so search finds them.
const SLOT_WORDS = SLOTS.map(s => s.label.toLowerCase())

export type SettingsSection =
  | 'profile'
  | 'security'
  | 'applications'
  | 'developer'
  | 'general'
  | 'display'
  | 'notifications'
  | 'network'
  | 'desktop'
  | 'privacy'
  | 'social'
  | 'p2p'
  | 'sync'
  | 'palette'
  | 'command_log'
  | 'information'

// What a caller may ask for: a section, or `settings`, which stands for General.
export type SettingsAsk = SettingsSection | 'settings' | 'sessions'

export type SettingsFocus =
  | 'account_limits'
  | 'activitypub'
  | 'bio'
  | 'display_name'
  | 'p2p_limits'
  | 'shortcuts'
  | 'network_check'
  | 'proxy_exception'
  | 'totp_on'
  | 'totp_off'
  | 'recovery_codes'
  | 'forget_devices'
  | 'create_token'
  | 'approve_device_sign_in'
  | 'backup_phrase'

export const SECTION_LABELS: Record<SettingsSection, string> = {
  profile: 'Profile',
  security: 'Security',
  applications: 'Connected applications',
  developer: 'Developer',
  general: 'General',
  display: 'Display and accessibility',
  notifications: 'Notifications',
  network: 'Network',
  desktop: 'Desktop app',
  privacy: 'Privacy',
  social: 'Posts and feeds',
  p2p: 'P2P',
  sync: 'Sync config',
  palette: 'Command palette',
  command_log: 'Command log',
  information: 'About and help',
}

// The heading each entry sits under in the nav.
export const SECTION_GROUPS: Record<SettingsSection, string> = {
  profile: 'Your account',
  security: 'Your account',
  applications: 'Your account',
  developer: 'Your account',
  privacy: 'Your account',
  social: 'Your account',
  general: 'App settings',
  display: 'App settings',
  notifications: 'App settings',
  network: 'App settings',
  desktop: 'App settings',
  palette: 'App settings',
  command_log: 'App settings',
  sync: 'App settings',
  p2p: 'Peer-to-peer',
  information: 'About',
}

// `p2p`: P2P is on for this account, or this device still holds its P2P data.
export const settingsSections = ({
  signedIn,
  p2p,
  desktop = false,
  applications = false,
  developer = false,
  social = true,
}: {
  signedIn: boolean
  p2p: boolean
  desktop?: boolean
  applications?: boolean
  developer?: boolean
  social?: boolean
}): SettingsSection[] => [
  'profile',
  ...(signedIn ? (['security', 'privacy'] as const) : []),
  ...(signedIn && social ? (['social'] as const) : []),
  ...(signedIn && applications ? (['applications'] as const) : []),
  ...(signedIn && developer ? (['developer'] as const) : []),
  'general',
  'display',
  'notifications',
  'network',
  ...(desktop ? (['desktop'] as const) : []),
  'palette',
  ...(signedIn ? (['command_log'] as const) : []),
  'sync',
  ...(signedIn && p2p ? (['p2p'] as const) : []),
  'information',
]

interface SettingsRow extends Omit<SearchRow, 'section'> {
  // Shown only to a signed-in account.
  account?: boolean
  // What the row is for a guest, who sees less of it.
  guest?: Pick<SearchRow, 'label' | 'line' | 'keywords'>
}

// The social controls supply their own labels. Include the terms people use
// to find them, keeping reader preferences separate from publishing consent.
const socialAliases: Record<(typeof socialRows)[number]['id'], string[]> = {
  user_social_feed: [
    'feed order',
    'feed preferences',
    'timeline preferences',
    'for you',
    'ranked feed',
    'personalised',
    'suggested posts',
    'recommendations',
  ],
  user_social_audience: [
    'post privacy',
    'guest access',
    'guest posts',
    'guests',
    'public profile posts',
    'read only',
    'recommend my posts',
    'RSS feed',
  ],
  user_social_activitypub: [
    'activity pub',
    'publish posts',
    'remote accounts',
    'muted accounts',
    'unmute remote accounts',
    'blocked remote accounts',
    'unblock remote accounts',
  ],
  user_social_content: ['post media', 'photos', 'post video', 'post audio', 'topics', 'voting'],
  user_social_interactions: [
    'follow',
    'following',
    'reply',
    'reposts',
    'favourites',
    'read later',
    'post alerts',
    'post notices',
  ],
}

const ROWS: Record<SettingsSection, SettingsRow[]> = {
  social: socialRows.map(row => ({
    ...row,
    keywords: ['social settings', ...row.keywords, ...socialAliases[row.id]],
  })),
  profile: [
    {
      id: 'user_account',
      label: 'Account',
      line: 'Who is signed in, on which instance, and the accounts on this device.',
      keywords: [
        'personal settings',
        'switch account',
        'manage accounts',
        'accounts on this device',
        'instance',
      ],
    },
    {
      id: 'user_letters',
      label: 'Letters',
      line: 'Open your mailbox, search conversations or write a new letter.',
      keywords: [
        'mail',
        'email',
        'e-mail',
        'mailbox',
        'inbox',
        'compose',
        'compose mail',
        'new letter',
        'write letter',
        'send mail',
        'drafts',
        'sent',
        'folders',
        'search mail',
      ],
      account: true,
    },
    {
      id: 'user_limits',
      label: 'Limits on this account',
      keywords: [
        'permissions',
        'access',
        'restrictions',
        'account policy',
        'upload limits',
        'storage limits',
      ],
      account: true,
    },
    {
      id: 'user_profile',
      label: 'Your profile',
      line: 'Display name, avatar, banner and about me.',
      keywords: [
        'my profile',
        'edit profile',
        'display name',
        'avatar',
        'banner',
        'about me',
        'bio',
        'server profiles',
      ],
      account: true,
    },
    {
      id: 'user_sign_in',
      label: 'Sign-in',
      line: 'Password, sign-in methods and logging out.',
      keywords: ['password', 'login', 'logout', 'log out', 'sign out', 'sign-in methods'],
      guest: {
        label: 'Exit guest mode',
        line: 'Leave guest mode on this device.',
        keywords: ['sign in', 'log out', 'account'],
      },
    },
    {
      id: 'user_trust',
      label: 'Proof of work',
      line: 'When your token expires and how to renew it.',
      keywords: ['proof of work', 'token', 'puzzle', 'renew', 'check'],
    },
    {
      id: 'user_instance',
      label: 'Instance details',
      line: 'The instance this account is on.',
      keywords: ['about', 'version', 'instance id'],
    },
  ],
  security: [
    {
      id: 'user_two_factor',
      label: 'Two-factor authentication',
      line: 'Authenticator app and recovery codes.',
      keywords: ['2fa', 'mfa', 'totp', 'setup key', 'QR code', 'two-step', 'recovery codes'],
    },
    {
      id: 'user_devices',
      label: 'Devices that skip the code',
      keywords: ['remembered devices', 'forget', 'trusted devices'],
    },
    { id: 'user_phrase', label: 'Backup phrase', keywords: ['recovery phrase', 'words'] },
    {
      id: 'user_tokens',
      label: 'Personal tokens',
      line: 'Give a script access to the parts of your account you choose.',
      keywords: ['API', 'scripts', 'access tokens', 'rotate', 'revoke'],
    },
    {
      id: 'user_sessions',
      label: 'Signed-in devices',
      line: 'See your sessions and sign out a device.',
      keywords: [
        'sessions',
        'active sessions',
        'where am I signed in',
        'devices',
        'last active',
        'IP address',
        'sign out',
        'linked devices',
        'encryption devices',
        'approve device',
        'approve a sign-in',
        'device code',
      ],
    },
  ],
  applications: [
    {
      id: 'user_applications',
      label: 'Connected applications',
      line: 'Review access, see activity or remove an application from this account.',
      keywords: [
        'apps',
        'connected apps',
        'app permissions',
        'manage apps',
        'oauth',
        'grants',
        'activity',
        'permissions',
        'revoke access',
        'sign out',
      ],
      account: true,
    },
  ],
  developer: [
    {
      id: 'user_developer',
      label: 'Developer',
      line: 'Register and manage applications, invitations, permissions and sign-in links.',
      keywords: ['oauth', 'developer', 'apps', 'register an app', 'adopt', 'metadata', 'client id'],
      account: true,
    },
    {
      id: 'user_plugins',
      label: 'Plugins',
      line: 'Review, disable or remove plugins on this device.',
      keywords: ['installed plugins', 'manage plugins', 'plugin permissions', 'extensions'],
      account: true,
    },
  ],
  privacy: [
    {
      id: 'user_privacy',
      label: 'Who can contact you',
      line: 'Who can DM you and who can send you friend requests.',
      keywords: [
        'direct messages',
        'dm',
        'friend requests',
        'who can message me',
        'contact permissions',
      ],
    },
    {
      id: 'user_links',
      label: 'Links',
      line: 'Warnings before outside links, tracking removal, link previews and trusted domains.',
      keywords: [
        'external links',
        'warning',
        'tracking',
        'trusted domains',
        'utm',
        'link previews',
        'p2p previews',
      ],
    },
    {
      id: 'user_photo_details',
      label: 'Photo details',
      line: 'Whether the location, camera and other details stay in the photos you send.',
      keywords: [
        'metadata',
        'exif',
        'gps',
        'location',
        'camera',
        'pictures',
        'images',
        'photo privacy',
      ],
    },
    {
      id: 'user_blocked',
      label: 'Blocked users',
      keywords: [
        'block',
        'unblock',
        'block list',
        'blocklist',
        'blocked people',
        'blocked accounts',
      ],
    },
  ],
  general: [
    {
      id: 'user_status',
      label: 'Appear offline',
      line: 'Others see you offline. Each server can have its own choice.',
      keywords: ['status', 'invisible', 'online'],
      account: true,
    },
    ...(VIEWED_HISTORY_ENABLED
      ? [
          {
            id: 'user_offline',
            label: 'Offline storage',
            line: 'Download conversations and manage saved text on this device.',
            keywords: [
              'offline',
              'storage',
              'recent',
              'history',
              'downloads',
              'attachments',
              'files',
              'channels',
              'direct messages',
            ],
            account: true,
          },
        ]
      : []),
    {
      id: 'user_p2p_storage',
      label: 'P2P storage',
      line: 'Download and keep history from your P2P contacts.',
      keywords: ['p2p', 'offline', 'storage', 'history', 'downloads'],
      account: true,
    },
    ...(SNIPPETS_ENABLED
      ? [
          {
            id: 'user_snippets',
            label: 'Snippets',
            line: 'Save replies and insert them in a message.',
            keywords: ['chat', 'quick replies', 'saved text'],
            account: true,
          },
        ]
      : []),
    {
      id: 'user_typing',
      label: 'Typing indicators',
      line: 'Show when others are typing and let them see when you type.',
      keywords: ['chat'],
    },
    {
      id: 'user_profanity',
      label: 'Filter profanity',
      line: 'Masks profanity in messages and names you see.',
      keywords: ['swearing', 'mask', 'chat'],
    },
    {
      id: 'user_rule_hide',
      label: HIDE_FLAGGED,
      line: 'Hides P2P server messages that the server rules flag, until you show them.',
      keywords: ['content filter', 'guard', 'automod', 'p2p', 'hide'],
      account: true,
    },
    {
      id: 'user_spoilers',
      label: 'Show spoilers',
      keywords: ['spoiler', 'chat'],
    },
    {
      id: 'user_replies',
      label: 'When people reply to me',
      line: 'Whether replies to your messages ping you.',
      keywords: ['reply', 'mention', 'ping', 'chat'],
      account: true,
    },
    {
      id: 'user_connection',
      label: 'Connection helpers',
      line: 'How calls, voice and P2P files connect.',
      keywords: ['voice and p2p', 'relay only', 'ip address', 'stun', 'turn'],
    },
    {
      id: 'user_voice_input',
      label: 'Voice and video devices',
      line: 'Choose a microphone, speakers and camera. Set input mode, noise suppression and sensitivity.',
      keywords: [
        'call sounds',
        'ringtone',
        'joining',
        'leaving',
        'push to talk',
        'ptt',
        'voice activity',
        'microphone',
        'input mode',
        'input device',
        'output device',
        'headphones',
        'headset',
        'speakers',
        'webcam',
        'release delay',
        'camera view',
        'hide my camera',
        'mirror my camera',
        'watch streams automatically',
        'screen share',
        'input sensitivity',
        'microphone test',
        'mic test',
        'noise suppression',
        'rnnoise',
      ],
    },
    {
      id: 'user_shortcuts',
      label: 'Keyboard shortcuts',
      line: 'Change navigation, app and voice shortcuts on this device.',
      keywords: [
        'keys',
        'keybinds',
        'keyboard',
        'shortcuts',
        'hotkeys',
        'bindings',
        'voice keys',
        'push to talk',
        'push to mute',
        'system-wide keys',
      ],
    },
    {
      id: 'user_relays',
      label: 'Your relays',
      line: 'Your own STUN or TURN servers.',
      keywords: ['relay', 'stun', 'turn'],
      account: true,
    },
    {
      id: 'user_announcements',
      label: 'Instance announcements',
      keywords: ['announcement', 'banner', 'appearance'],
    },
    {
      id: 'user_theme',
      label: 'Light theme',
      keywords: ['light', 'dark', 'black', 'theme', 'appearance'],
    },
    {
      id: 'user_theme_library',
      label: 'VS Code themes',
      line: 'Import, use and remove themes kept on this device.',
      keywords: ['theme library', 'VS Code', 'JSON', 'JSONC', 'import', 'appearance'],
    },
    {
      id: 'user_theme_colors',
      label: 'Theme colors',
      line: 'Choose the accent palette and Black theme outline on this device.',
      keywords: ['accent', 'purple', 'outline', 'Black', 'color', 'appearance'],
    },
    {
      id: 'user_style',
      label: 'Style',
      line: 'Standard or Vintage, on this device.',
      keywords: ['vintage', 'retro', 'pixel', 'april fools', 'appearance'],
    },
    {
      id: 'user_animations',
      label: 'Animations',
      line: 'Things fade and move when they open, arrive or change.',
      keywords: [
        'motion',
        'reduced motion',
        'battery saver',
        'data saver',
        'power saving',
        'follow my device',
        'appearance',
        'subtle',
        'lively',
        'custom',
        ...SLOT_WORDS,
      ],
    },
    {
      id: 'user_avatars',
      label: 'Profile pictures',
      line: 'Show uploaded pictures, built-in avatars, or one kind of avatar for everyone.',
      keywords: ['avatar', 'pfp', 'picture', 'identicon', 'appearance'],
    },
    {
      id: 'user_avatar_motion',
      label: 'Animate pictures',
      line: 'Play animated pictures when pointed at, always, or never.',
      keywords: ['avatar', 'pfp', 'gif', 'animation', 'motion', 'appearance'],
    },
    {
      id: 'user_trust_device',
      label: 'This device',
      line: 'How many cores a check uses, and getting new tokens before they run out.',
      keywords: ['proof of work', 'puzzle speed', 'cores', 'solver', 'check'],
    },
    {
      id: 'user_streamer',
      label: 'Streamer mode',
      line: 'Blurs server names, usernames, and DM names until hovered.',
      keywords: ['blur', 'hide names'],
    },
    {
      id: 'user_fun',
      label: 'Fun effects',
      line: 'Seasonal pictures, confetti and surprises in the app.',
      keywords: [
        'confetti',
        'seasons',
        'celebrations',
        'holidays',
        'easter eggs',
        'reaction confetti',
        'message effects',
        'fun moments',
        'birthday',
        'hemisphere',
        'reset effects',
      ],
    },
  ],
  desktop: [
    {
      id: 'user_desktop',
      label: 'Window and notifications',
      keywords: ['close to tray', 'menu bar', 'mute notifications', 'AppImage', 'launcher'],
    },
    {
      id: 'user_login',
      label: 'Start on login',
      keywords: ['autostart', 'startup', 'start hidden', 'start my server'],
    },
    {
      id: 'user_capture',
      label: 'Streamer mode programs',
      keywords: ['OBS', 'XSplit', 'screen capture', 'running programs', 'automatic detection'],
    },
    {
      id: 'user_updates',
      label: 'Updates',
      keywords: ['update', 'version', 'release notes', 'weekly builds', 'stable', 'download'],
    },
    {
      id: 'user_uninstall',
      label: 'Uninstall',
      keywords: ['remove', 'installed apps', 'package manager', 'Finder'],
    },
  ],
  display: [
    {
      id: 'user_display_preview',
      label: 'Preview',
      line: 'How messages and the app look on this device.',
      keywords: ['appearance', 'accessibility', 'preview'],
    },
    {
      id: 'user_display_zoom',
      label: 'Zoom',
      keywords: ['scale', 'size', 'bigger', 'smaller', 'accessibility'],
    },
    {
      id: 'user_display_text',
      label: 'Message text',
      keywords: ['font size', 'text size', 'accessibility'],
    },
    {
      id: 'user_display_spacing',
      label: 'Space between message groups',
      keywords: ['density', 'spacing', 'gap'],
    },
    {
      id: 'user_display_compact',
      label: 'Compact messages',
      keywords: ['density', 'compact mode', 'avatars', 'pictures'],
    },
    {
      id: 'user_display_links',
      label: 'Underline links',
      keywords: ['links', 'accessibility'],
    },
    {
      id: 'user_display_toolbar',
      label: 'Message toolbar',
      keywords: ['hover bar', 'quick reactions', 'more button', 'double-click', 'shift', 'actions'],
    },
    {
      id: 'user_captions',
      label: 'Transcription and live captions',
      line: 'Read voice messages and follow calls or stages with captions.',
      keywords: [
        'accessibility',
        'voice',
        'audio',
        'speech',
        'transcribe',
        'transcript',
        'cc',
        'whisper',
        'model',
        'language',
        'api',
      ],
    },
    {
      id: 'user_display_announce',
      label: 'Announce new messages',
      keywords: ['screen reader', 'read aloud', 'live region', 'accessibility'],
    },
    {
      id: 'user_display_composer',
      label: 'Message box buttons',
      keywords: ['composer', 'GIF button', 'emoji button', 'send button'],
    },
    {
      id: 'user_display_channel_typing',
      label: 'Typing in the channel list',
      keywords: ['typing indicators', 'avatars', 'dots', 'accessibility'],
    },
    {
      id: 'user_display_muted_unread',
      label: 'Show unread on muted channels, faded',
      keywords: ['channel list', 'unread dot', 'muted channel badge', 'accessibility'],
    },
    {
      id: 'user_display_saturation',
      label: 'Saturation',
      keywords: ['color', 'grayscale', 'accessibility'],
    },
    {
      id: 'user_display_gifs',
      label: 'Autoplay GIFs',
      keywords: ['gif', 'animation', 'reduced motion', 'accessibility', 'when pointed at'],
    },
  ],
  network: [
    {
      id: 'user_device_proxy',
      label: 'Device proxy',
      line: 'Change your connection or hold all traffic.',
      keywords: [
        'network',
        'proxy chain',
        'PAC',
        'HTTP',
        'SOCKS',
        'Shadowsocks',
        'pause',
        'resume',
      ],
    },
    {
      id: 'user_proxy_rules',
      label: 'Exceptions',
      line: 'Choose a route for a host, account or P2P identity.',
      keywords: ['network', 'proxy', 'domain', 'direct'],
    },
    {
      id: 'user_web_proxy',
      label: 'I use a proxy',
      line: 'Use TCP or TLS relays for calls and P2P.',
      keywords: ['webrtc', 'connection', 'proxy', 'browser', 'relay'],
    },
    {
      id: 'user_network_check',
      label: 'Your connection',
      line: 'Check your visible IP address.',
      keywords: ['network', 'ip address', 'check'],
    },
    {
      id: 'user_address_card',
      label: 'Signed address cards',
      line: 'Check an anchor file against a CID on this device.',
      keywords: ['address', 'network', 'instance', 'anchor', 'signature', 'CID'],
    },
    {
      id: 'user_mesh',
      label: 'Mesh',
      line: 'Manage paired Meshtastic nodes and check how much text fits in a packet.',
      keywords: ['mesh', 'LoRa', 'Meshtastic', 'radio', 'pairing'],
      guest: { label: 'Mesh', line: 'Mesh needs an account.', keywords: ['LoRa', 'Meshtastic'] },
    },
  ],
  notifications: [
    {
      id: 'user_notifications',
      label: 'Notifications',
      line: 'Desktop notifications and custom settings for servers and DMs.',
      keywords: [
        'desktop notifications',
        'sound',
        'alerts',
        'mute',
        'unmute',
        'muting',
        'muted channels',
        'muted servers',
        'muted DMs',
        'mentions',
        'notification level',
      ],
    },
  ],
  command_log: [
    {
      id: 'user_command_log',
      label: 'Command log',
      keywords: [
        'history',
        'commands',
        'replies',
        'notices',
        'retention',
        'pause logging',
        'export',
      ],
      account: true,
    },
  ],
  palette: [
    {
      id: 'user_palette',
      label: 'Find a command or place',
      keywords: [
        'command palette',
        'open command palette',
        'open palette',
        'quick search',
        'shortcut',
        'prefixes',
        'find commands',
      ],
    },
    {
      id: 'user_palette_index',
      label: 'Search index',
      keywords: ['indexing', 'clear index', 'message search', 'member search', 'loaded only'],
    },
    {
      id: 'user_palette_history',
      label: 'History',
      keywords: [
        'recent commands',
        'forget recent commands',
        'clear history',
        'API request history',
      ],
      guest: {
        label: 'History',
        keywords: ['recent commands', 'forget recent commands', 'clear history'],
      },
    },
  ],
  sync: [
    {
      id: 'user_move',
      label: 'Move to another device',
      line: 'Bring your accounts, settings and P2P identities to a new device.',
      keywords: ['transfer', 'new phone', 'qr', 'pair'],
    },
    {
      id: 'user_sync',
      label: 'Sync config',
      line: 'Export, import or share your settings.',
      keywords: ['export', 'import', 'share link', 'config link'],
    },
  ],
  p2p: [
    {
      id: 'user_p2p',
      label: 'Peer-to-peer',
      line: 'Your P2P identity, files, devices and storage on this device.',
      keywords: [
        'p2p',
        'identity',
        'peers',
        'contacts',
        'advanced',
        'limits',
        'storage limits',
        'background sync',
        'automatic downloads',
        'devices',
        'account badge',
        'pause p2p',
      ],
    },
  ],
  information: [
    { id: 'user_info_about', label: 'About' },
    {
      id: 'user_info_docs',
      label: 'Docs',
      line: 'Using the app, running an instance, the API and the P2P protocol.',
      keywords: ['help', 'documentation', 'manual', 'api'],
    },
    {
      id: 'user_info_accounts',
      label: 'Accounts and passwords',
      keywords: ['login', 'word passwords'],
    },
    {
      id: 'user_info_files',
      label: 'Files and attachments',
      keywords: ['uploads', 'expiry'],
    },
    { id: 'user_info_voice', label: 'Voice and video', keywords: ['calls', 'webrtc'] },
    { id: 'user_info_servers', label: 'Servers and identity', keywords: ['guests', 'invites'] },
    { id: 'user_info_moderation', label: 'Moderation', keywords: ['profanity', 'rate limits'] },
  ],
}

// The rows of a section that show for this account on this device, for search and the nav.
export const settingsRows = (
  section: SettingsSection,
  {
    signedIn,
    desktop,
    shell = desktop,
    security,
    funEffects = true,
    p2p = false,
    letters = false,
    profileVisibility = false,
    remoteProfiles = false,
    webPush = false,
  }: {
    signedIn: boolean
    desktop: boolean
    shell?: boolean
    security?: { on: boolean; enrol: boolean; phrase: boolean; tokens?: boolean }
    funEffects?: boolean
    p2p?: boolean
    letters?: boolean
    profileVisibility?: boolean
    remoteProfiles?: boolean
    webPush?: boolean
  }
): SearchRow[] =>
  (section === 'desktop' && !desktop ? [] : ROWS[section])
    .filter(row =>
      shell
        ? row.id !== 'user_web_proxy'
        : row.id !== 'user_device_proxy' && row.id !== 'user_proxy_rules'
    )
    .filter(r => signedIn || !r.account)
    .filter(r => letters || r.id !== 'user_letters')
    .filter(r => p2p || r.id !== 'user_p2p_storage')
    .filter(r => funEffects || (r.id !== 'user_fun' && r.id !== 'user_style'))
    .filter(r => {
      if (!security) return true
      if (r.id === 'user_two_factor') return security.enrol || security.on
      if (r.id === 'user_devices') return security.on
      if (r.id === 'user_tokens') return security.tokens === true
      if (r.id === 'user_phrase') return security.phrase
      return true
    })
    .map(({ account: _account, guest, ...row }) => {
      if (!signedIn) return { section, ...row, ...guest }
      // Search terms for optional controls follow the same gates as their
      // host rows. Do not change the shared catalog when switching accounts.
      if (row.id === 'user_privacy') {
        row.keywords = [
          ...(row.keywords ?? []),
          ...(profileVisibility
            ? [
                'profile visibility',
                'who can see my profile',
                'find me by name',
                'who can see your profile and find you by name',
              ]
            : []),
          ...(remoteProfiles
            ? ['profile on other instances', 'remote profile', 'profile federation']
            : []),
        ]
      }
      if (row.id === 'user_notifications' && webPush)
        row.keywords = [...(row.keywords ?? []), 'push notifications', 'quiet hours', 'time zone']
      return { section, ...row }
    })

const FOCUS_SECTION: Record<SettingsFocus, SettingsSection> = {
  account_limits: 'profile',
  activitypub: 'social',
  bio: 'profile',
  display_name: 'profile',
  p2p_limits: 'p2p',
  shortcuts: 'general',
  network_check: 'network',
  proxy_exception: 'network',
  totp_on: 'security',
  totp_off: 'security',
  recovery_codes: 'security',
  forget_devices: 'security',
  create_token: 'security',
  approve_device_sign_in: 'security',
  backup_phrase: 'security',
}

export const sectionFor = (
  ask: SettingsAsk | null | undefined,
  focus: SettingsFocus | null | undefined,
  shown: readonly SettingsSection[]
): SettingsSection => {
  const want = focus
    ? FOCUS_SECTION[focus]
    : ask === 'settings'
      ? 'general'
      : ask === 'sessions'
        ? 'security'
        : ask
  return want && shown.includes(want) ? want : (shown[0] ?? 'profile')
}
