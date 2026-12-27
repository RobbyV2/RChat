import { policyOf } from '../policy'
import { grantLabels, type GrantAction } from '../identity/grants'
import { hasAuthenticator } from '../identity/protections'
import {
  Bell,
  Blocks,
  BookOpen,
  CircleUserRound,
  Command,
  CodeXml,
  Copy,
  Eye,
  EyeOff,
  Globe,
  Info,
  MonitorCog,
  MonitorSmartphone,
  Moon,
  Newspaper,
  Settings,
  ShieldOff,
  SlidersHorizontal,
  Sparkles,
  Type,
  UserPen,
  UserRound,
  Waypoints,
  type LucideIcon,
} from 'lucide-react'
import { AVATAR_MODES, AVATAR_MODE_LABELS, parseAvatarMode } from '../avatar_setting'
import { UNAVAILABLE } from '../capabilities'
import { DOCS_PATH, docsFor } from '../docs_link'
import { instanceLabel } from '../instance_label'
import { MOTION_CHOICES, motionLabel } from '../motion/setting'
import { capabilities, desktopInfo, docsViewer, inShell } from '../platform'
import { filterSwitch } from '../profanity'
import type { RChatState } from '../store_types'
import { canEditDisplayName } from '../display_name'
import type { AccountSession } from '../client/session'
import type { P2pApp } from '../p2p/app/runtime'
import { settingsSections, type SettingsSection } from '../settings_sections'
import { socialAccount } from '../social_preferences'
import { signInRowActions, ssoActions } from '../sso_actions'
import { signedIn } from './global'
import { networkActions } from './network'
import { p2pLimitActions } from './p2p_limits'
import type { Action } from './types'
import { unnamed, notAName } from '../names'

// Settings that guests keep on this device too.
const local = (s: RChatState) => s.me !== null || s.guest

const filterNow = (s: RChatState) =>
  filterSwitch(capabilities().wasm, s.profanityOn, s.profanityFailed)

// The entries the settings nav shows for this account.
export const shownSections = (s: RChatState, acct: AccountSession, identity?: P2pApp | null) =>
  settingsSections({
    signedIn: signedIn(s),
    social: socialAccount(s),
    applications: s.settings.oauth_provider !== undefined,
    developer: s.settings.oauth_provider === true,
    desktop: desktopInfo() !== null && inShell(),
    p2p:
      (s.settings.p2p && !!identity?.useP2p.getState().account) ||
      (signedIn(s) && policyOf(s)?.values.p2p === false) ||
      acct.identities.offlineData().length > 0,
  })

// Keep mailbox and compose terms on the Letters commands so their account
// and privacy gates apply.
const KEYWORDS: Partial<Record<SettingsSection, string[]>> = {
  social: [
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
  profile: ['account', 'account settings', 'personal settings', 'avatar', 'password', 'instance'],
  privacy: [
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
  notifications: [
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
  general: [
    'shortcuts',
    'keybinds',
    'keyboard',
    'voice',
    'video',
    'connection',
    'microphone',
    'camera',
  ],
  p2p: ['peer-to-peer', 'contacts'],
  developer: ['oauth', 'applications', 'client id', 'register', 'invitations', 'manage plugins'],
  applications: [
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
  security: [
    'sessions',
    'devices',
    'sign out',
    'logged in',
    'IP address',
    'account security',
    'active sessions',
    'signed in devices',
  ],
  palette: [
    'preferences',
    'quick search',
    'search index',
    'clear index',
    'recent commands',
    'palette history',
  ],
  network: ['proxy', 'relay', 'IP address', 'WebRTC'],
  desktop: ['updates', 'start on login', 'tray', 'Streamer mode programs', 'AppImage'],
  information: ['help', 'documentation'],
}

const section = (id: SettingsSection, title: string, icon: LucideIcon): Action => ({
  id:
    id === 'applications'
      ? 'apps.connected'
      : id === 'security'
        ? 'security.open'
        : `settings_${id}`,
  title,
  scope: 'global',
  group: 'settings',
  icon,
  keywords: KEYWORDS[id] ?? ['preferences'],
  available: ({ acct, identity, s }) => shownSections(s, acct, identity).includes(id),
  run: ({ acct }) => acct.store.getState().openDialog({ kind: 'settings', section: id }),
})

const securityActions: Action[] = (
  [
    ['two_factor.setup', 'Set up two-factor', 'totp_on'],
    ['two_factor.recovery_codes', 'Get new recovery codes', 'recovery_codes'],
    ['two_factor.off', 'Turn off two-factor', 'totp_off'],
    ['devices.forget_all', 'Forget devices that skip the code', 'forget_devices'],
  ] as const
).map(([id, title, focus]) => ({
  id,
  secret: true,
  title,
  scope: 'global',
  group: 'settings',
  icon: MonitorSmartphone,
  keywords:
    focus === 'forget_devices'
      ? ['trusted devices', 'remembered devices']
      : ['2FA', 'MFA', 'TOTP', 'authenticator'],
  available: ({ s }) =>
    signedIn(s) &&
    (focus === 'totp_on'
      ? s.settings.two_factor === true && !hasAuthenticator(s.me)
      : hasAuthenticator(s.me)),
  run: ({ acct }) =>
    acct.store.getState().openDialog({ kind: 'settings', section: 'security', focus }),
}))

const tokenActions: Action[] = (
  [
    ['edit', 'Edit personal token'],
    ['rotate', 'Rotate personal token'],
    ['revoke', 'Revoke personal token'],
    ['all', 'Revoke all personal tokens'],
  ] as const
).map(([action, title]) => ({
  id: action === 'all' ? 'tokens.revoke_all' : `token.${action}`,
  title,
  scope: 'global',
  secret: true,
  danger: action !== 'edit',
  targets: ['personal_token'],
  available: ({ s, target }) =>
    signedIn(s) &&
    target.kind === 'personal_token' &&
    (action === 'revoke' || action === 'all' || s.settings.personal_tokens === true),
  run: ({ target }) => {
    if (target.kind === 'personal_token') target.select(action)
  },
}))

const grantActions: Action[] = (Object.keys(grantLabels) as GrantAction[]).map(action => ({
  id: 'grant.' + action,
  title: grantLabels[action],
  scope: 'global',
  secret: true,
  danger: action === 'remove' || action === 'sign_out',
  targets: ['application_grant'],
  available: ({ s, target }) =>
    signedIn(s) &&
    target.kind === 'application_grant' &&
    (action !== 'encrypted' || target.encrypted),
  run: ({ target }) => {
    if (target.kind === 'application_grant') target.select(action)
  },
}))
export const settingsActions: Action[] = [
  {
    id: 'account.limits',
    title: 'Limits on this account',
    scope: 'global',
    group: 'settings',
    icon: SlidersHorizontal,
    keywords: ['permissions', 'access', 'restrictions', 'account policy', 'account limits'],
    available: ({ s }) => signedIn(s) && !!policyOf(s)?.restricted.length,
    run: ({ acct }) =>
      acct.store.getState().openDialog({ kind: 'settings', focus: 'account_limits' }),
  },
  ...grantActions,
  ...tokenActions,
  {
    id: 'devices.approve_sign_in',
    title: 'Approve a sign-in on another device',
    icon: MonitorSmartphone,
    scope: 'global',
    group: 'settings',
    secret: true,
    keywords: ['device code', 'CLI', 'sign in'],
    available: ({ s }) => signedIn(s) && s.settings.oauth_provider === true,
    run: ({ acct }) =>
      acct.store.getState().openDialog({
        kind: 'settings',
        section: 'security',
        focus: 'approve_device_sign_in',
      }),
  },
  {
    id: 'tokens.create',
    secret: true,
    title: 'Create a personal token',
    keywords: ['API token', 'access token'],
    scope: 'global',
    group: 'settings',
    available: ({ s }) => signedIn(s) && s.settings.personal_tokens === true,
    run: ({ acct }) =>
      acct.store
        .getState()
        .openDialog({ kind: 'settings', section: 'security', focus: 'create_token' }),
  },
  {
    id: 'devices.forget',
    secret: true,
    title: 'Forget this device',
    scope: 'global',
    danger: true,
    targets: ['remembered_device'],
    available: ({ s, target }) => signedIn(s) && target.kind === 'remembered_device',
    run: ({ target }) => {
      if (target.kind === 'remembered_device') target.forget()
    },
  },
  {
    id: 'devices.forget_others',
    secret: true,
    title: 'Forget all devices',
    scope: 'global',
    danger: true,
    targets: ['remembered_device'],
    available: ({ s, target }) => signedIn(s) && target.kind === 'remembered_device',
    run: ({ target }) => {
      if (target.kind === 'remembered_device') target.forgetAll()
    },
  },
  {
    id: 'display_name',
    unavailable: ({ s }) =>
      policyOf(s)?.values.display_names === false
        ? 'Display names are off for your account.'
        : null,
    title: 'Change display name',
    scope: 'global',
    group: 'settings',
    icon: UserPen,
    keywords: ['name', 'nickname', 'profile'],
    available: ({ s }) => canEditDisplayName(s) || policyOf(s)?.values.display_names === false,
    run: ({ acct }) =>
      acct.store.getState().openDialog({ kind: 'settings', focus: 'display_name' }),
  },
  {
    id: 'theme',
    title: 'Theme',
    label: ({ s }) =>
      unnamed(s.theme === 'light' ? 'Switch to dark theme' : 'Switch to light theme'),
    scope: 'global',
    group: 'settings',
    icon: Moon,
    keywords: ['theme', 'appearance', 'dark', 'light'],
    available: () => true,
    run: ({ acct }) =>
      acct.store.getState().setTheme(acct.store.getState().theme === 'light' ? 'dark' : 'light'),
  },
  {
    id: 'streamer',
    title: 'Streamer mode',
    label: ({ s }) => unnamed(s.streamer ? 'Turn off streamer mode' : 'Turn on streamer mode'),
    scope: 'global',
    group: 'settings',
    icon: EyeOff,
    iconFor: ({ s }) => (s.streamer ? Eye : EyeOff),
    keywords: ['blur', 'privacy'],
    available: () => true,
    run: ({ acct }) => acct.store.getState().setStreamer(!acct.store.getState().streamer),
  },
  {
    id: 'avatars',
    targets: ['picture'],
    title: 'Profile pictures',
    subtitle: ({ s }) => AVATAR_MODE_LABELS[parseAvatarMode(s.avatarMode)],
    scope: 'global',
    group: 'settings',
    icon: CircleUserRound,
    keywords: ['avatar', 'pfp', 'identicon', 'color', 'appearance'],
    args: [
      {
        kind: 'choice',
        name: 'value',
        prompt: 'On this device, show',
        choices: ({ s }) =>
          AVATAR_MODES.map(mode => ({
            value: mode,
            label: notAName(AVATAR_MODE_LABELS[mode]),
            radio: true,
            checked: parseAvatarMode(s.avatarMode) === mode,
          })),
      },
    ],
    available: () => true,
    run: ({ acct }, { value }) => acct.store.getState().setAvatarMode(parseAvatarMode(value)),
  },
  {
    id: 'typing',
    title: 'Typing indicators',
    label: ({ s }) =>
      unnamed(s.typingOn ? 'Turn off typing indicators' : 'Turn on typing indicators'),
    scope: 'global',
    group: 'settings',
    icon: Type,
    available: ({ s }) => local(s),
    run: ({ acct }) => acct.store.getState().setTypingOn(!acct.store.getState().typingOn),
  },
  {
    id: 'animations',
    title: 'Animations',
    label: ({ s }) => unnamed(s.anim.on ? 'Turn off animations' : 'Turn on animations'),
    scope: 'global',
    group: 'settings',
    icon: Sparkles,
    keywords: ['motion', 'appearance'],
    available: ({ s }) => local(s),
    run: ({ acct }) => {
      const { anim, setAnim } = acct.store.getState()
      setAnim({ ...anim, on: !anim.on })
    },
  },
  {
    id: 'animation_style',
    title: 'Animation style',
    label: ({ s }) =>
      unnamed(s.anim.style === 'lively' ? 'Use subtle animations' : 'Use lively animations'),
    scope: 'global',
    group: 'settings',
    icon: Sparkles,
    keywords: ['motion', 'appearance', 'subtle', 'lively'],
    available: ({ s }) => local(s) && s.anim.on,
    run: ({ acct }) => {
      const { anim, setAnim } = acct.store.getState()
      setAnim({ ...anim, style: anim.style === 'lively' ? 'subtle' : 'lively' })
    },
  },
  {
    id: 'motion',
    title: 'Motion',
    subtitle: ({ s }) => motionLabel(s.anim.motion),
    scope: 'global',
    group: 'settings',
    icon: Sparkles,
    keywords: ['animations', 'reduced', 'appearance'],
    args: [
      {
        kind: 'choice',
        name: 'value',
        prompt: 'Motion',
        choices: ({ s }) =>
          MOTION_CHOICES.map(c => ({
            value: c.value,
            label: notAName(c.label),
            radio: true,
            checked: s.anim.motion === c.value,
          })),
      },
    ],
    available: ({ s }) => local(s),
    run: ({ acct }, { value }) => {
      const { anim, setAnim } = acct.store.getState()
      const motion = MOTION_CHOICES.find(c => c.value === value)?.value
      if (motion) setAnim({ ...anim, motion })
    },
  },
  {
    id: 'profanity',
    title: 'Profanity filter',
    label: ({ s }) =>
      unnamed(filterNow(s).on ? 'Turn off the profanity filter' : 'Turn on the profanity filter'),
    subtitle: ({ s }) => (filterNow(s).note ? UNAVAILABLE : undefined),
    scope: 'global',
    group: 'settings',
    icon: EyeOff,
    keywords: ['filter', 'mask'],
    available: ({ s }) => local(s),
    run: ({ acct }) => {
      const { usable, on, note } = filterNow(acct.store.getState())
      if (usable) acct.store.getState().setProfanityOn(!on)
      else acct.store.getState().setError(note)
    },
  },
  {
    id: 'spoilers',
    title: 'Show spoilers',
    label: ({ s }) =>
      unnamed(s.showSpoilers === 'always' ? 'Show spoilers on click' : 'Always show spoilers'),
    scope: 'global',
    group: 'settings',
    icon: Eye,
    available: ({ s }) => local(s),
    run: ({ acct }) =>
      acct.store
        .getState()
        .setShowSpoilers(acct.store.getState().showSpoilers === 'always' ? 'click' : 'always'),
  },
  {
    id: 'appear_offline',
    title: 'Appear offline',
    label: ({ s }) => unnamed(s.me?.appear_offline ? 'Stop appearing offline' : 'Appear offline'),
    scope: 'global',
    group: 'settings',
    icon: EyeOff,
    keywords: ['status', 'invisible', 'presence'],
    available: ({ s }) => signedIn(s),
    run: ({ acct }) =>
      void acct.store.getState().setAppearOffline(!acct.store.getState().me?.appear_offline),
  },
  ...p2pLimitActions,
  ...ssoActions,
  ...signInRowActions,
  {
    id: 'session_remove_device',
    title: 'Remove device',
    scope: 'global',
    danger: true,
    targets: ['linked_device'],
    available: ({ s, target }) => signedIn(s) && target.kind === 'linked_device',
    run: ({ target }) => {
      if (target.kind === 'linked_device') target.remove()
    },
  },
  {
    id: 'session_sign_out',
    title: 'Sign out',
    scope: 'global',
    danger: true,
    targets: ['account_session'],
    available: ({ s, target }) => signedIn(s) && target.kind === 'account_session',
    run: ({ target }) => {
      if (target.kind === 'account_session') target.signOut()
    },
  },
  {
    id: 'session_sign_out_others',
    title: 'Sign out all other sessions',
    scope: 'global',
    danger: true,
    targets: ['account_session'],
    available: ({ s, target }) =>
      signedIn(s) && target.kind === 'account_session' && !!target.signOutOthers,
    run: ({ target }) => {
      if (target.kind === 'account_session') target.signOutOthers?.()
    },
  },
  {
    id: 'open_docs',
    title: 'Open docs',
    scope: 'global',
    group: 'settings',
    icon: BookOpen,
    keywords: ['help', 'documentation', 'manual', 'api'],
    available: ({ acct, s }) =>
      docsFor(acct.conn, s.settings, instanceLabel(s.instance, s.instanceHost || acct.conn.host))
        .kind === 'open',
    run: () => void docsViewer().open(DOCS_PATH),
  },
  {
    id: 'settings_settings',
    title: 'Open settings',
    scope: 'global',
    group: 'settings',
    icon: Settings,
    keywords: ['preferences'],
    available: () => true,
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'settings' }),
  },
  section('profile', 'Settings: Profile', UserRound),
  section('security', 'Open security settings', MonitorSmartphone),
  ...securityActions,
  section('applications', 'Open connected applications', Blocks),
  section('developer', 'Manage developer applications', CodeXml),
  section('general', 'Settings: General', SlidersHorizontal),
  section('notifications', 'Settings: Notifications', Bell),
  { ...section('network', 'Settings: Network', Globe), available: () => !inShell() },
  ...networkActions,
  section('desktop', 'Settings: Desktop app', MonitorCog),
  section('privacy', 'Settings: Privacy', ShieldOff),
  section('social', 'Posts and feeds settings', Newspaper),
  section('p2p', 'Settings: P2P', Waypoints),
  section('sync', 'Settings: Sync config', Copy),
  section('palette', 'Settings: Command palette', Command),
  section('information', 'Settings: About and help', Info),
]
