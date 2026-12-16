import { jsonText } from './canonical'
import { answer, core } from './core_load'

type Fields = Record<string, unknown>

// A register value as the P2P module reads it: whether the write is read, and what it says.
export const registerRead = <T>(kind: string, c: Fields): { valid: boolean; read: T | null } =>
  answer(core().registerRead(kind, jsonText(c)))

// The values a register keeps of `values`, each by its key: one signed value per key was chosen
// first, then the module applies the register's caps. `intake`: a destination's channel limits.
export const registerKept = <T extends Fields>(
  kind: string,
  values: readonly { id: string; ts: number; c: T }[],
  intake?: Record<string, number>
): ReadonlyMap<string, T> => {
  const writes = jsonText(values.map(({ id, ts, c }) => ({ id, ts, c })))
  const kept = answer<[string, number][]>(
    core().registerKept(kind, writes, intake === undefined ? undefined : JSON.stringify(intake))
  )
  return new Map(kept.map(([key, at]) => [key, values[at].c]))
}
