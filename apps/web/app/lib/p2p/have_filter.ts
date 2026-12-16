import { jsonText } from './canonical'
import { core } from './core_load'

// Event ids are SHA-256 digests. Four disjoint 18-bit slices pick bits independently. At 16 bits
// per head the false-positive probability is at most (1 - exp(-4/16))^4. The P2P module makes
// and reads the filter.

export function haveFilter(ids: readonly string[]): string {
  return core().haveFilter(jsonText(ids))
}

export function readHaveFilter(raw: unknown): ((id: string) => boolean) | null {
  if (typeof raw !== 'string') return null
  const f = core().HaveFilter.read(raw)
  return f ? id => f.mayHave(id) : null
}
