import { AGREED } from './limits'
import { utf8 } from './canonical'

export interface IntakeChange {
  members?: boolean
  max?: number | null
  by?: 'any' | 'managers'
}

type Fields = Record<string, unknown>

export function validIntake(c: Fields) {
  if (utf8(JSON.stringify(c)).length > 4096) return false
  if (c.gone !== undefined && typeof c.gone !== 'boolean') return false
  if (c.gone === true) return true
  return (
    (c.members === undefined || typeof c.members === 'boolean') &&
    (c.max === undefined ||
      (typeof c.max === 'number' &&
        Number.isSafeInteger(c.max) &&
        c.max >= 0 &&
        c.max <= AGREED.followsPerChannel)) &&
    (c.by === undefined || c.by === 'any' || c.by === 'managers')
  )
}

export function intakeContent(old: Fields | undefined, ch: string, change: IntakeChange): Fields {
  const value: Fields = { ...old, ...change, ch }
  delete value.gone
  if (value.max === null) delete value.max
  return value
}
