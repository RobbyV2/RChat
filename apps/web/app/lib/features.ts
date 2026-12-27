import { acceptsRegistration } from './registration'
import { parseProfileChoices, parseProfileLevel } from './profile_choice'
import type { PublicSettings } from './api/gen'
import { BEFORE_SWITCHES, FEATURES, type FeatureKey } from './features/registry.gen'
import type { DmCreation, Registration, ServerCreation, ServerJoining, SiteSettings } from './types'

// The site-wide feature switches (`GET /api/settings`), each a plain on or off, and how each
// reads on an older instance that sends none, come from the registry.
export type { FeatureKey } from './features/registry.gen'
// The site's setting keys. The full registry also contains choices made only by places.
export const FEATURE_KEYS = FEATURES.filter(f => f.site !== null).map(f => f.key)

const registrationOf = (value: unknown): Registration => {
  if (typeof value !== 'string') return 'open'
  return value === 'open' || value === 'codes' || value === 'sso' || value === 'closed'
    ? value
    : 'closed'
}

// An older instance lets everyone join. A value this app does not know reads as the strictest.
const joiningOf = (value: unknown): ServerJoining => {
  if (typeof value !== 'string') return 'everyone'
  return value === 'everyone' || value === 'invites' || value === 'nobody' ? value : 'nobody'
}

// An older instance lets everyone create servers. A value this app does not know reads as the
// strictest.
const creationOf = (value: unknown): ServerCreation => {
  if (typeof value !== 'string') return 'everyone'
  return value === 'everyone' || value === 'some' ? value : 'nobody'
}

const dmCreationOf = (value: unknown): DmCreation => {
  if (typeof value !== 'string') return 'everyone'
  return value === 'everyone' || value === 'friends' ? value : 'nobody'
}

// An instance from before profile visibility has neither; one from before the choices lets
// accounts only narrow.
const profileSettings = (sent: Record<string, unknown>) => {
  const level = parseProfileLevel(sent.profile_visibility)
  return level
    ? { profile_visibility: level, profile_choices: parseProfileChoices(sent.profile_choices) }
    : { profile_visibility: undefined, profile_choices: undefined }
}

// The settings as clients use them: missing or malformed switches read as an older instance's.
export const siteSettings = (wire: PublicSettings | SiteSettings): SiteSettings => {
  const s = wire as SiteSettings
  const sent = s as unknown as Record<string, unknown>
  const switches = Object.fromEntries(
    FEATURE_KEYS.map(key => [
      key,
      typeof sent[key] === 'boolean' ? sent[key] : BEFORE_SWITCHES[key],
    ])
  ) as Record<FeatureKey, boolean>
  return {
    ...s,
    ...switches,
    registration: registrationOf(sent.registration),
    server_joining: joiningOf(sent.server_joining),
    proxy_apps: sent.proxy_apps === 'admins' ? 'admins' : 'off',
    device_sign_in:
      sent.device_sign_in === 'on' || sent.device_sign_in === 'not_admins'
        ? sent.device_sign_in
        : 'off',
    application_registration:
      sent.oauth_provider === true ? creationOf(sent.application_registration) : 'nobody',
    server_creation: creationOf(sent.server_creation),
    dm_creation: dmCreationOf(sent.dm_creation),
    ...profileSettings(sent),
    upload_expiry_max_days:
      Number.isInteger(sent.upload_expiry_max_days) && (sent.upload_expiry_max_days as number) >= 0
        ? (sent.upload_expiry_max_days as number)
        : 0,
    password_change: sent.password_change === 'encouraged' ? 'encouraged' : 'required',
    temp_password_hours:
      Number.isInteger(sent.temp_password_hours) && (sent.temp_password_hours as number) >= 0
        ? (sent.temp_password_hours as number)
        : 72,
    e2ee_compliance_key:
      typeof sent.e2ee_compliance_key === 'string' && sent.e2ee_compliance_key !== ''
        ? sent.e2ee_compliance_key
        : null,
  }
}

// What the app shows before the instance's settings arrive.
export const DEFAULT_FEATURES: Record<FeatureKey, boolean> & { registration: Registration } = {
  ...BEFORE_SWITCHES,
  registration: 'open',
}

// Sign-up options advertised to visitors before they follow a registration link.
export const passwordSignup = (s: SiteSettings) => acceptsRegistration(s)

// What guests are asked to do before they can post or talk.
export const accountPrompt = (s: SiteSettings) =>
  passwordSignup(s) ? 'Create an account' : 'Log in'

// P2P runs for the signed-in account only once the instance's settings say P2P is on, so a
// switched-off instance never starts it. `open(null)` stops it.
export const createP2pGate = (open: (username: string | null) => void) => {
  let user: string | null = null
  let on: boolean | null = null
  return {
    account(username: string | null) {
      user = username
      open(on ? user : null)
    },
    settings(s: SiteSettings) {
      if (s.p2p === on) return
      on = s.p2p
      open(on ? user : null)
    },
  }
}
