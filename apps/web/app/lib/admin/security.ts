import type { RequiredProtection } from '../api/gen'
import { requirements } from '../identity/protections'
import { fromLocalInput } from '../scheduled'

export const SECURITY_GROUPS = [
  { label: 'Temporary passwords', key: 'new_password', control: 'password_change' },
  { label: 'Authenticator codes', key: 'totp', control: 'two_factor' },
  { label: 'Backup phrases', key: 'backup_phrase', control: 'backup_phrase' },
] as const

export const securityControl = (row: { key: string; under?: string }) =>
  SECURITY_GROUPS.some(group => group.control === (row.under ?? row.key))

export const PROTECTION_STATES = [
  { id: 'met', label: 'Met' },
  { id: 'grace', label: 'Setting up' },
  { id: 'overdue', label: 'Limited' },
] as const

export const protectionFilters = () =>
  requirements().flatMap(requirement =>
    PROTECTION_STATES.map(({ id, label }) => ({
      value: `${requirement.key}:${id}`,
      label: `${requirement.label} · ${label}`,
    }))
  )

export const protectionFilter = (value?: string | null) =>
  protectionFilters().find(f => f.value === value)?.value ?? ''

export const stateLabel = (state: string) =>
  PROTECTION_STATES.find(s => s.id === state)?.label ?? state

export const scopeLabel = (scope: string) => {
  switch (scope) {
    case 'off':
      return 'Nobody'
    case 'everyone':
      return 'Everyone'
    case 'admins':
      return 'Site admins'
    case 'temporary':
      return 'Accounts with a temporary password'
    default:
      return scope
  }
}

export const factorLabel = (factor?: string) => {
  switch (factor) {
    case 'on':
      return 'On'
    case 'off':
      return 'Off'
    case 'provider':
      return 'By provider'
    default:
      return 'Unknown'
  }
}

export const maxDeadline = (now: number) => now + 30 * 86400
export const mayExtend = ({ key, state, deadline }: RequiredProtection, now: number) =>
  (key === 'totp' || key === 'backup_phrase') &&
  (state === 'overdue' || (state === 'grace' && deadline != null && deadline < maxDeadline(now)))

export const newDeadline = (value: string, current: number | null | undefined, now: number) => {
  const parsed = fromLocalInput(value)
  if (parsed === null) return null
  const until = Math.floor(parsed / 1000)
  return until > Math.max(current ?? 0, now) && until <= maxDeadline(now) ? until : null
}
