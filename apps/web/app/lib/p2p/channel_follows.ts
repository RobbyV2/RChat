import { jsonText } from './canonical'
import { answer, core } from './core_load'
import { registerRead } from './register_read'

export interface IntakeChange {
  members?: boolean
  max?: number | null
  by?: 'any' | 'managers'
}

type Fields = Record<string, unknown>

export function validIntake(c: Fields) {
  return registerRead('intake', c).valid
}

export function intakeContent(old: Fields | undefined, ch: string, change: IntakeChange): Fields {
  const before = old === undefined ? undefined : jsonText(old)
  return answer(core().intakeContent(before, ch, JSON.stringify(change)))
}
