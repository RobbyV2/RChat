// The rows of the site administration page's Features section: every control the page changes,
// with the name of its setting in the server config. The rows come from the settings registry.

import { securityControl } from './admin/security'
import { socialKeywords } from './admin/social'
import { ADMIN_GROUPS, ADMIN_ROWS } from './admin/rows.gen'
import type { SearchRow } from './settings_search'
import type { SiteSettings } from './types'
import type { AdminSection } from './view'

export { ADMIN_GROUPS, ADMIN_ROWS }

export type AdminGroup = (typeof ADMIN_GROUPS)[number]

export interface RowOption {
  value: string
  label: string
  // What choosing it means.
  line?: string
}

interface Base {
  // The setting's name in the settings and in the server's list of controls.
  key: string
  env: string
  group: AdminGroup
  label: string
  line: string
  // The key of the row it sits under.
  under?: string
  keywords?: string[]
}

export type AdminRow =
  | (Base & {
      kind: 'switch'
      // What off means, shown while it is off.
      off?: string
    })
  | (Base & {
      kind: 'choice'
      options: RowOption[]
      // A list with each option's line, instead of chips.
      list?: boolean
      // Shown under the choices.
      note?: string
    })
  | (Base & { kind: 'text'; min: number; max: number; lines: boolean; placeholder?: string })
  | (Base & { kind: 'number'; min: number; max: number; unit: string })
  | (Base & { kind: 'targets' })
  // A list of usernames and server:role entries.
  | (Base & { kind: 'names' })
  // A control another section edits.
  | (Base & { kind: 'link'; to: AdminSection; action: string })
  // A control only the server config or its own editor sets.
  | (Base & { kind: 'info' })

export const adminRow = (key: string) => ADMIN_ROWS.find(r => r.key === key)

// The rows of a group that stand on their own, in order.
export const groupRows = (group: AdminGroup) =>
  ADMIN_ROWS.filter(r => r.group === group && r.under === undefined)

// Follow each child before its siblings, including the people listed under
// a registration policy that itself belongs to a feature switch.
export const rowsUnder = (key: string): AdminRow[] =>
  ADMIN_ROWS.filter(row => row.under === key).flatMap(row => [row, ...rowsUnder(row.key)])

export const APPLICATION_CONTROLS = ['oauth_provider', 'personal_tokens']
const applicationKeys = new Set(
  APPLICATION_CONTROLS.flatMap(key => [key, ...rowsUnder(key).map(row => row.key)])
)
export const applicationControl = (row: AdminRow) => applicationKeys.has(row.key)

// Each control points search to its section.
export const featureSearchRows = (): SearchRow[] =>
  ADMIN_ROWS.map(r => ({
    section:
      r.kind === 'link'
        ? r.to
        : securityControl(r)
          ? 'security'
          : applicationControl(r)
            ? 'applications'
            : 'features',
    group: r.kind === 'link' ? undefined : r.group,
    id: r.key,
    label: r.label,
    line: [r.line, ...(r.kind === 'choice' ? r.options.map(o => o.label) : [])].join(' '),
    keywords: socialKeywords(r.key, r.keywords),
    env: r.env,
  }))

// Keep a stored sign-on-only setting visible even if its last provider was removed.
export const registrationOptions = (
  stored: SiteSettings['registration'],
  providers = false
): RowOption[] => {
  const row = adminRow('registration')
  const options = row?.kind === 'choice' ? row.options : []
  return options.flatMap(o => {
    if (o.value !== 'sso' || providers) return [o]
    return stored === 'sso'
      ? [{ ...o, line: 'No sign-in provider is set up, so nobody can sign up.' }]
      : []
  })
}

// A setting's value as a row's control reads it.
export const settingOf = (settings: SiteSettings, key: string): unknown =>
  (settings as unknown as Record<string, unknown>)[key]
