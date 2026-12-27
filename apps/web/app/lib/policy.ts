// The public site settings also drive the admin editor. Resolve a separate
// view for actions by the signed-in account, never write its exceptions back.
import type { AccountPolicy } from './account_policy'
import type { SiteSettings } from './site_settings'
import type { RChatState } from './store_types'

type Login = Pick<RChatState, 'me' | 'guest' | 'accountRules'>
type State = Login & Pick<RChatState, 'settings' | 'publicSettings' | 'policyPending'>
export const siteDefaults = (s: Pick<State, 'publicSettings' | 'settings'>) =>
  s.publicSettings ?? s.settings

export function policyOf(s: Login) {
  const rules = s.accountRules
  return s.me && !s.guest && rules && rules.username === s.me.username && !rules.session.aborted
    ? rules.value
    : null
}

// Only the server's account options may affect switches. In particular, a
// future option that happens to share an instance-only key must be ignored.
const account = [
  'server_search',
  'friend_requests',
  'display_names',
  'asset_uploads',
  'asset_previews',
  'profanity_filter',
  'server_reports',
  'instance_reports',
  'reminders',
  'password_login',
  'backup_phrase',
  'onboarding',
  'client_other_instances',
  'fun_effects',
  'bulk',
] as const
const caps = [
  'p2p',
  'p2p_attachments',
  'p2p_backup',
  'calls',
  'incoming_webhooks',
  'outgoing_webhooks',
] as const

const projected = new WeakMap<AccountPolicy, { site: SiteSettings; settings: SiteSettings }>()

export function accountSettings(s: State): SiteSettings {
  const site = siteDefaults(s)
  const policy = policyOf(s)
  if (!policy) return site
  const saved = projected.get(policy)
  if (saved && saved.site === site) return saved.settings
  const settings = { ...site }
  const values = policy.values
  for (const key of account) {
    const value = values[key]
    if (typeof value === 'boolean') settings[key] = value
  }
  // If site settings changed before the refetch, a stale account answer
  // cannot re-enable a feature that the instance just turned off.
  for (const key of caps) {
    if (values[key] === false) settings[key] = false
  }
  const joining = values.server_joining
  if (joining === 'everyone' || joining === 'invites' || joining === 'nobody')
    settings.server_joining = joining
  const creation = values.server_creation
  if (creation === 'everyone' || creation === 'some' || creation === 'nobody')
    settings.server_creation = creation
  const visibility = values.profile_visibility
  const siteLevel = site.profile_visibility
  if (
    siteLevel &&
    ((visibility === 'shared' && siteLevel !== 'shared') ||
      (visibility === 'public_servers' && siteLevel === 'everyone'))
  ) {
    settings.profile_visibility = visibility
    if (site.profile_choices === 'any') settings.profile_choices = 'narrower'
  }
  projected.set(policy, { site, settings })
  return settings
}

// Apply changes to the two sources in one store update. Otherwise consumers
// could briefly open P2P on an account that cannot use it, or the admin editor
// could populate an instance patch from the current account's own values.
export function withPolicy(
  s: State,
  accountRules: Login['accountRules'],
  site = siteDefaults(s),
  pending = false
) {
  const next = { me: s.me, guest: s.guest, settings: site, accountRules }
  if (policyOf(next))
    return {
      settings: accountSettings(next),
      publicSettings: site,
      accountRules,
      policyPending: false,
    }
  // Starting a peer identity makes network connections. Wait for the account's
  // first answer (including an older instance's 404) before opening it.
  if (pending)
    return {
      settings: { ...site, p2p: false },
      publicSettings: site,
      accountRules: null,
      policyPending: true,
    }
  return { settings: site, publicSettings: undefined, accountRules: null, policyPending: false }
}

export function withSiteSettings(s: State, site: SiteSettings) {
  return withPolicy(s, s.accountRules, site, s.policyPending)
}

function membershipLimit(s: State) {
  const n = policyOf(s)?.values.servers_per_account
  return typeof n === 'number' &&
    Number.isSafeInteger(n) &&
    n > 0 &&
    (s.me?.servers.length ?? 0) >= n
    ? `Your account can join up to ${n} ${n === 1 ? 'server' : 'servers'}. Leave one to join another.`
    : null
}

export function createBlock(s: State) {
  const rule = accountSettings(s).server_creation
  if (
    rule === 'nobody' ||
    (s.me?.can_create_servers === false &&
      (rule === 'some' || !policyOf(s)?.values.server_creation))
  )
    return siteDefaults(s).server_creation === 'nobody'
      ? 'Creating servers is off here.'
      : 'Creating servers is off for your account.'
  return membershipLimit(s)
}

export function joinBlock(s: State) {
  if (s.guest) return null
  if (accountSettings(s).server_joining === 'nobody')
    return siteDefaults(s).server_joining === 'nobody'
      ? 'Joining servers is off here.'
      : 'Joining servers is off for your account.'
  return membershipLimit(s)
}

export function leaveBlock(s: State, name: string) {
  const policy = policyOf(s)
  return policy?.values.server_leave === false &&
    (s.accountRules?.locked?.has(name) || policy.auto_join.items.some(row => row.key === name))
    ? "You can't leave this server."
    : null
}

export const searchBlock = (s: State) =>
  accountSettings(s).server_search === false
    ? siteDefaults(s).server_search === false
      ? 'Server search is off here.'
      : 'Server search is off for your account.'
    : null

export function dmOpenBlock(s: State & Pick<RChatState, 'dms'>, username?: string) {
  // Opening an existing conversation and starting a new one are different
  // server operations even though the client uses one endpoint for both.
  if (username && (s.me?.username === username || s.dms.some(dm => dm.other.username === username)))
    return null
  const direct = policyOf(s)?.values.dm_creation
  const rule =
    direct === 'everyone' || direct === 'friends' || direct === 'servers' || direct === 'nobody'
      ? direct
      : siteDefaults(s).dm_creation
  return rule === 'nobody'
    ? siteDefaults(s).dm_creation === 'nobody'
      ? 'New conversations are off here.'
      : 'New conversations are off for your account.'
    : null
}

export const dmWriteBlock = (s: State, username: string) =>
  s.me?.username !== username && policyOf(s)?.values.dm_writes === false
    ? 'DMs are off for your account.'
    : null

export const friendBlock = (s: State) =>
  accountSettings(s).friend_requests === false
    ? siteDefaults(s).friend_requests === false
      ? 'Friend requests are off here.'
      : 'Friend requests are off for your account.'
    : null

export const callBlock = (s: State) =>
  accountSettings(s).calls === false
    ? siteDefaults(s).calls === false
      ? 'Calls are turned off on this site.'
      : 'Calls are off for your account.'
    : null

// Keep access to existing encrypted messages and recovery. The account cap
// controls enabling encryption, independently of the instance's E2EE engine.
export const encryptionBlock = (s: Login) =>
  policyOf(s)?.values.e2ee === false ? 'Enabling encryption is off for your account.' : null

export function reportBlock(s: State, key: 'instance_reports' | 'server_reports') {
  if (policyOf(s)?.values[key] !== false) return null
  return siteDefaults(s)[key] === false
    ? 'Reports are off here.'
    : 'Reports are off for your account.'
}

export function letterBlock(s: Login, remote: boolean, files: boolean) {
  const values = policyOf(s)?.values
  if (values?.letters === false) return 'Letters are off for your account.'
  if (remote && values?.letters_remote === 'off')
    return 'Letters to other instances are off for your account.'
  if (files && values?.letters_files === false) return 'Files in Letters are off for your account.'
  return null
}

export function p2pBlock(s: State) {
  if (policyOf(s)?.values.p2p !== false) return null
  return siteDefaults(s).p2p ? 'P2P is off for your account.' : 'P2P is off here.'
}

export const profileEditBlock = (s: Login) =>
  policyOf(s)?.values.profile_edits === false ? "Your account can't change its profile here." : null

export const messageLimit = (s: Login, fallback: number) => {
  const n = policyOf(s)?.values.message_chars
  return typeof n === 'number' && Number.isSafeInteger(n) && n >= 0
    ? Math.min(n, fallback)
    : fallback
}

export const uploadLimit = (s: Login, fallback: number) => {
  const n = policyOf(s)?.values.upload_mib
  return typeof n === 'number' && Number.isSafeInteger(n) && n >= 0
    ? Math.min(n * 1024 * 1024, fallback)
    : fallback
}
