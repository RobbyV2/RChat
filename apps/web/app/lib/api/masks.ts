import { anything, parseJson } from '../schema'

// Permission masks live in the client as bigints. Both representations use
// the same names. JSON needs special handling outside the safe integer range.

export const MASKS = new Set([
  'perms',
  'my_perms',
  'moderation_masked',
  'everyone_perms',
  'allow',
  'deny',
  'mask',
])

// Text that is not JSON throws, as a body that cannot be read.
export const readJson = (text: string): unknown => {
  const read = parseJson(text, anything, (key, value, context?: { source?: string }) => {
    if (!MASKS.has(key) || typeof value !== 'number') return value
    if (Number.isSafeInteger(value)) return BigInt(value)
    const raw = context?.source
    return raw && /^-?\d{1,20}$/.test(raw) ? BigInt(raw) : value
  })
  if (!read.ok) throw new SyntaxError('The answer is not JSON')
  return read.value
}

export const writeJson = (value: unknown): string =>
  JSON.stringify(value, (_key, part: unknown) => {
    if (typeof part !== 'bigint') return part
    const n = Number(part)
    if (Number.isSafeInteger(n)) return n
    // Older engines cannot spell a large integer exactly in a JSON write.
    const raw = (JSON as { rawJSON?: (text: string) => unknown }).rawJSON
    if (!raw) throw new RangeError('Cannot represent this integer in JSON')
    return raw(String(part))
  })
