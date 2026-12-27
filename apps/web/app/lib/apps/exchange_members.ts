import { accountUsername, formatQualified, hostOf } from '../qualified'
import type { Field } from './installed'
import { invalid } from './exchange_rows'

export interface DestinationMember {
  username: string
  address: string
}

// The instance only permits a user value for the current actor. Never consult
// a hostname, member list or claimed account link supplied by an import.
export function destinationMember(
  username: string | null,
  origin: string
): DestinationMember | null {
  const host = hostOf(origin)
  if (!host || !username || accountUsername(username) !== username) return null
  return { username, address: formatQualified(username, host) }
}

export function memberLabel(value: unknown): string {
  if (
    typeof value !== 'string' ||
    !value ||
    value !== value.trim() ||
    value.length > 512 ||
    /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(value)
  )
    invalid('A member label is invalid.', 'values')
  return value
}

type Values = Record<string, unknown>
type Transform = (field: Field, value: unknown, path: string) => unknown

// Walk only declared record fields. Do not expand absent values, read defaults,
// or interpret strings in documents, markdown and ordinary text as identities.
export function transformFields(
  fields: Field[],
  values: Values,
  transform: Transform,
  prefix = ''
): Values {
  const out: Values = {}
  function visit(field: Field, value: unknown, path: string): unknown {
    if (value == null) return undefined
    if (field.type === 'object') {
      if (typeof value !== 'object' || Array.isArray(value))
        invalid('Expected an object.', field.name)
      return transformFields(field.fields ?? [], value as Values, transform, path + '.')
    }
    if (field.type === 'list') {
      const item = field.of
      if (!Array.isArray(value) || !item) invalid('Expected a list.', field.name)
      return value.map((v, i) => visit(item, v, path + '[' + i + ']')).filter(v => v !== undefined)
    }
    return transform(field, value, path)
  }
  for (const [key, value] of Object.entries(values)) {
    const field = fields.find(f => f.name === key)
    if (!field) invalid('The record contains an undeclared field.', 'values')
    const result = visit(field, value, prefix + key)
    if (result !== undefined) out[key] = result
  }
  return out
}

// Qualify only projected member fields. The package cannot supply new evidence
// of identity, but a reader can compare this address with its own session.
export function exportValues(fields: Field[], values: Values, origin: string) {
  const host = hostOf(origin)
  return transformFields(fields, values, (field, value) => {
    if (field.type !== 'user') return value
    const label = memberLabel(value)
    return host && !label.includes('@') ? formatQualified(label, host) : label
  })
}
