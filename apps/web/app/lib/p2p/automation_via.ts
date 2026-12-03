import { isRecord } from '../bytes'

// The `via` field of an op a runner posts for an automation: the doc it ran. Old readers ignore
// it, and a reader believes it only when the doc's author and the poster may run that op.

const ID = /^[A-Za-z0-9_-]{1,64}$/

export const viaField = (auto?: string): { via?: { auto: string } } =>
  auto ? { via: { auto } } : {}

// The doc an op says it ran for, read at display only; null when it says none or can't be read.
export const viaOf = (c: Record<string, unknown>): string | null =>
  isRecord(c.via) && typeof c.via.auto === 'string' && ID.test(c.via.auto) ? c.via.auto : null
