import { sharedRules } from '../perms'
import { catalog } from './rules'
import type { Me } from '../api/gen'
export type Key = 'new_password' | 'totp' | 'backup_phrase'

export type Requirement = { key: Key; label: string; step: string; ask: string; action: string }

const COPY = {
  new_password: { ask: 'Choose your own password', action: 'Change' },
  totp: { ask: 'Set up authenticator codes', action: 'Set up' },
  backup_phrase: { ask: 'Save a backup phrase', action: 'Set up' },
}
export const requirements = (): readonly Requirement[] =>
  catalog().requirements.map(r => ({ ...r, ...COPY[r.key] }))

export const whyText = (label: string) => `${label} requires it.`
export const ADMIN_LINE = 'You can also change this requirement in Site administration.'

export type Unmet = { key: string; deadline?: number | null }
export type MeProtections = { unmet: Unmet[]; restricted: boolean }
export type Mode = 'none' | 'grace' | 'restricted'
export type FormatDate = (unixSecs: number) => string

const known = (unmet: readonly Unmet[]) =>
  requirements().flatMap(r => {
    const hit = unmet.find(u => u.key === r.key)
    return hit ? [{ requirement: r, deadline: hit.deadline ?? null }] : []
  })

export const modeOf = (p: MeProtections | null): Mode => (!p ? 'none' : readRuleMode(p))

const readRuleMode = (p: MeProtections): Mode => {
  const mode = sharedRules().identity_protection_mode(p.unmet.length > 0, p.restricted)
  if (mode === 'none' || mode === 'grace' || mode === 'restricted') return mode
  throw new Error('Invalid protection state')
}

export const banner = (p: MeProtections | null, date: FormatDate, hidden = false) => {
  if (hidden || modeOf(p) !== 'grace') return null
  const first = known(p?.unmet ?? [])[0]
  if (!first) return null
  const { requirement, deadline } = first
  return {
    key: requirement.key,
    text: deadline === null ? `${requirement.ask}.` : `${requirement.ask} by ${date(deadline)}.`,
    action: requirement.action,
  }
}

export const guidedSetup = (
  p: MeProtections,
  required: readonly string[],
  date: FormatDate,
  label: string,
  admin: { isSiteAdmin: boolean; noUsableAdmin: boolean } = {
    isSiteAdmin: false,
    noUsableAdmin: false,
  }
) => {
  const unmet = known(p.unmet)
  const current = unmet[0] ?? null
  const steps = requirements()
    .filter(r => required.includes(r.key))
    .map(r => ({
      key: r.key,
      label: r.label,
      state: !unmet.some(u => u.requirement.key === r.key)
        ? ('Done' as const)
        : r.key === current?.requirement.key
          ? ('Now' as const)
          : ('Next' as const),
    }))
  const deadline = current?.deadline ?? null
  return {
    heading: `${label} requires a few things before you continue.`,
    steps,
    current: current?.requirement.key ?? null,
    later: !p.restricted && deadline !== null ? `You have until ${date(deadline)}` : null,
    adminLine: admin.isSiteAdmin && admin.noUsableAdmin ? ADMIN_LINE : null,
  }
}

export const serverBanner = (server: string) =>
  `${server} needs two-factor for your role. Your moderator tools here are off until you set it up.`

// Older instances omit account factors from the signed-in profile.
export const hasAuthenticator = (me: Me | null) => me?.two_factor === true

export const setupRequired = (me: Me | null) =>
  me?.password_temporary?.change === 'required' || me?.protections?.restricted === true
