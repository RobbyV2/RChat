import { fromLocalInput } from '../scheduled'
import { isSocialControl, socialControl, socialKeywords } from './social'
import type { ops } from '../api/gen'
import type { ResultOf } from '../api/ops'

export type SiteAdmins = ResultOf<typeof ops.site_admins>
export type AccessProfile = ResultOf<typeof ops.admin_profiles>[number]
export type AccessOption = ResultOf<typeof ops.admin_profile_catalog>[number]
export type UserAccess = ResultOf<typeof ops.admin_user_policy>
export type RegistrationCode = ResultOf<typeof ops.registration_codes>['items'][number]

export function adminRemoval(site: SiteAdmins, row: SiteAdmins['admins'][number]) {
  if (row.locked) return { reason: 'Set in the config file.', last: false }
  const remaining = site.admins.filter(a => a.usable && a.uid !== row.uid).length
  if (remaining < site.minimum)
    return { reason: 'Add another site admin who can sign in first.', last: false }
  return { reason: null, last: remaining === 0 }
}

// A changed empty option is an explicit request to inherit. Leave unrelated
// values alone, including ones this version of the app cannot edit.
export function changedOptions(before: Values, after: Values): Values {
  return Object.fromEntries(
    [...new Set([...Object.keys(before), ...Object.keys(after)])]
      .filter(key => before[key] !== after[key])
      .map(key => [key, after[key] ?? null])
  )
}

const titles: Record<string, string> = {
  require_backup_phrase: 'Require a backup phrase',
  require_new_password: 'Change a temporary password first',
  require_totp: 'Require authenticator codes',
  dm_creation: 'Start direct messages',
  dm_writes: 'Write direct messages',
  p2p: 'P2P',
  servers_scope: 'Available servers',
  server_creation: 'Create servers',
  server_joining: 'Join servers',
  server_leave: 'Leave automatically joined servers',
}

export const optionTitle = (key: string) => {
  if (Object.hasOwn(titles, key)) return titles[key]
  return socialControl(key)?.label ?? key.replaceAll('_', ' ').replace(/^./, c => c.toUpperCase())
}

export function matchesOption(option: AccessOption, query: string) {
  const search = query.trim().toLowerCase()
  if (!search) return true
  const { key, label } = option
  const keywords = socialKeywords(key)
  const text = [optionTitle(key), label, key, ...(keywords ?? [])].join(' ').toLowerCase()
  return keywords ? search.split(/\s+/).every(word => text.includes(word)) : text.includes(search)
}

export function optionText(value: unknown) {
  if (typeof value === 'boolean') return value ? 'On' : 'Off'
  if (typeof value === 'number') return String(value)
  if (typeof value === 'string') return optionTitle(value)
  if (Array.isArray(value)) return value.map(String).join(', ') || 'None'
  return 'Default'
}

export type UseLimit = 'one' | 'number' | 'unlimited'
export type Expiry = '1' | '7' | '30' | 'until' | 'never'

export function codeLimits(
  limit: UseLimit,
  count: string,
  used: number,
  expiry: Expiry,
  date: string,
  now: number
) {
  const max_uses = limit === 'unlimited' ? null : limit === 'one' ? 1 : Number(count)
  if (max_uses !== null && (!Number.isSafeInteger(max_uses) || max_uses < Math.max(1, used)))
    return {
      error: 'The use limit must be a whole number at least as large as the number of sign-ups.',
    } as const
  const expires_at =
    expiry === 'never'
      ? null
      : expiry === 'until'
        ? Math.floor((fromLocalInput(date) ?? 0) / 1000)
        : now + Number(expiry) * 86400
  if (expires_at !== null && (!Number.isFinite(expires_at) || expires_at <= now))
    return { error: 'Choose an expiry in the future.' } as const
  return { max_uses, expires_at }
}

export type Values = Record<string, unknown>

export function allowedChoices(option: AccessOption) {
  const choices = option.choices ?? []
  if (option.class !== 'cap') return choices
  const start = choices.indexOf(String(option.site_value))
  return choices.slice(Math.max(0, start))
}

export function limitRange(option: AccessOption) {
  const site = option.site_value
  const unlimited = option.zero_unlimited && site === 0
  const max = typeof site === 'number' && !unlimited ? site : (option.max ?? undefined)
  const min =
    option.zero_unlimited && !unlimited ? Math.max(1, option.min ?? 0) : (option.min ?? undefined)
  return { min, max }
}

export function mostOpen(options: AccessOption[], values: Values) {
  // Only touch settings in the catalog. Unknown extensions stay intact on edit.
  const result = { ...values }
  for (const o of options) {
    // Keep inherited and explicit post permissions intact until individually changed.
    if (isSocialControl(o.key)) continue
    if (
      o.kind === 'number' ||
      (o.class === 'cap' && o.site_value === false) ||
      (o.class === 'floor' && o.site_value === true)
    ) {
      delete result[o.key]
    } else if (o.kind === 'choice') {
      const first = allowedChoices(o)[0]
      if (first) result[o.key] = first
    } else if (o.kind === 'boolean') {
      result[o.key] =
        o.class !== 'floor' && o.key !== 'profanity_filter' && o.key !== 'pow_required'
    }
  }
  return result
}

export function optionLock(option: AccessOption, editingDefault: boolean) {
  if (
    isSocialControl(option.key) &&
    (option.class !== 'cap' || option.kind !== 'boolean' || typeof option.site_value !== 'boolean')
  )
    return 'Site permission unavailable.'
  if (editingDefault && option.locked)
    return option.kind === 'number' ? 'Server limit' : 'Change this in Features.'
  if (option.class === 'cap' && option.site_value === false) return 'Off site-wide.'
  if (option.class === 'floor' && option.site_value === true) return 'Required site-wide.'
  return null
}

export function dmShortcuts(
  options: AccessOption[],
  values: Values,
  inherited: Values,
  editingDefault: boolean
) {
  const selected = (option: AccessOption) =>
    values[option.key] ??
    inherited[option.key] ??
    (editingDefault ? option.site_value : option.default_value)
  const off = options.some(
    o =>
      (o.key === 'dm_creation' && selected(o) === 'nobody') ||
      (o.key === 'dm_writes' && selected(o) === false)
  )
  return off
    ? options.filter(
        o =>
          (o.key === 'letters' || o.key === 'p2p') &&
          selected(o) === true &&
          !optionLock(o, editingDefault)
      )
    : []
}

export function serverValues(value: unknown) {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : []
}

// One name per line preserves spaces and punctuation within a username.
export function moveNames(input: string) {
  return [
    ...new Set(
      input
        .split(/\r?\n/)
        .map(v => v.trim().toLowerCase())
        .filter(Boolean)
    ),
  ]
}

// Empty arrays in the values map mark an explicit choice of no servers.
// Without the marker or any server rows the list follows Default.
export function profileList(
  profile: AccessProfile | null | undefined,
  field: 'listed' | 'auto_join'
) {
  if (!profile) return null
  const keys = profile[field]
  return keys.length || Object.hasOwn(profile.values, 'servers_' + field) ? keys : null
}

// A named profile can allow password sign-in even when Default does not.
export function profilePasswords(profiles: AccessProfile[], id: number | null, site: boolean) {
  if (id === null) return site
  const selected = profiles.find(p => p.id === id)
  if (!selected) return false
  const value = selected.values.password_login
  return value === undefined ? site : value === true
}

export function profileChanges(
  profile: AccessProfile | null,
  values: Values,
  listed: string[] | null,
  auto: string[] | null
) {
  const changes = changedOptions(profile?.values ?? {}, values)
  // The API takes lists as separate fields, including on duplication.
  delete changes.servers_listed
  delete changes.servers_auto_join
  return {
    values: changes,
    ...(listed !== profileList(profile, 'listed') && { listed }),
    ...(auto !== profileList(profile, 'auto_join') && { auto_join: auto }),
  }
}

export function profileServers(profiles: AccessProfile[], id: number | null, defaults: string[]) {
  const base = profiles.find(p => p.is_default)
  const selected = profiles.find(p => p.id === id) ?? base
  const scope = selected?.values.servers_scope ?? base?.values.servers_scope
  const listed = scope === 'listed' ? (profileList(selected, 'listed') ?? base?.listed ?? []) : null
  const own = profileList(selected, 'auto_join')
  // Registration gives matching instance defaults priority at a membership cap.
  const joins = own ? [...new Set([...defaults.filter(k => own.includes(k)), ...own])] : defaults
  const visible = listed ? joins.filter(key => listed.includes(key)) : joins
  const cap = selected?.values.servers_per_account
  return { listed, joins: typeof cap === 'number' && cap > 0 ? visible.slice(0, cap) : visible }
}
