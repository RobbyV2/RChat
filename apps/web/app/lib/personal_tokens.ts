import type { PersonalToken, TokenLevel } from './api/gen'
import { normalizeTicks } from './identity/consent'
import { catalog } from './identity/rules'
import type { Operation } from './openapi'
import { fromLocalInput } from './scheduled'

export type TokenPreset = { level: TokenLevel; scopes: string[] }

export const operationPreset = (op: Operation): TokenPreset | null => {
  if (!op.tokenScopes?.length) return null
  const scopes = op.tokenScopes.find(
    choice => choice.length && choice.every(s => catalog().write.includes(s))
  )
  if (!scopes) return null
  return { level: op.method === 'GET' ? 'read' : 'write', scopes: normalizeTicks(scopes) }
}

export const expiryOptions = [
  ['1', '1 day'],
  ['7', '7 days'],
  ['30', '30 days'],
  ['90', '90 days'],
  ['365', '1 year'],
  ['date', 'Choose a date'],
  ['never', 'Never'],
] as const

export const expiryOf = (choice: string, date: string, never: boolean, now: number) => {
  if (!expiryOptions.some(([value]) => value === choice)) return null
  if (choice === 'never') return never ? { never: true } : null
  if (choice !== 'date') return { days: Number(choice) }
  const at = fromLocalInput(date)
  return at !== null && at > now ? { expires_at: Math.floor(at / 1000) } : null
}

export type TokenEdit = TokenPreset & Pick<PersonalToken, 'name' | 'servers' | 'register_apps'>

export const tokenDraft = (token: PersonalToken | null, preset?: TokenPreset): TokenEdit => ({
  name: token?.name ?? '',
  level: token?.level ?? preset?.level ?? 'read',
  scopes: token?.scopes ?? preset?.scopes ?? catalog().read,
  servers: token?.servers ?? null,
  register_apps: token?.register_apps ?? false,
})

export const chooseScope = (selected: readonly string[], key: string, on: boolean) =>
  normalizeTicks(on ? [...selected, key] : selected.filter(s => s !== key))
