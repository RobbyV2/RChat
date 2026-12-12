import { anything, parseJson, type Schema } from '../schema'

const encoder = new TextEncoder()
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })
const protectedNames = new Set(['__proto__', 'prototype', 'constructor'])

export const safeKey = (name: string) => !protectedNames.has(name)

// Compact JSON with sorted keys. Comparing the original bytes also rejects duplicate
// keys, including ones whose spellings differ only in string escapes.
function canonicalText(value: unknown, budget: { nodes: number }, depth = 0): string {
  if (++budget.nodes > 16_384 || depth > 32) throw new RangeError()
  if (value === null || typeof value === 'boolean') return String(value)
  if (typeof value === 'number' && Number.isFinite(value)) return JSON.stringify(value)
  if (typeof value === 'string' && !/[\ud800-\udfff]/u.test(value)) return JSON.stringify(value)
  if (Array.isArray(value))
    return '[' + value.map(item => canonicalText(item, budget, depth + 1)).join(',') + ']'
  if (typeof value !== 'object') throw new TypeError()
  const record = value as Record<string, unknown>
  return (
    '{' +
    Object.keys(record)
      .sort()
      .map(key => {
        if (!safeKey(key)) throw new TypeError()
        return (
          canonicalText(key, budget, depth + 1) +
          ':' +
          canonicalText(record[key], budget, depth + 1)
        )
      })
      .join(',') +
    '}'
  )
}

export const canonicalData = (value: unknown) => encoder.encode(canonicalText(value, { nodes: 0 }))

export function readCanonical<T>(data: Uint8Array, schema: Schema<T>, maxBytes: number): T | null {
  if (data.length > maxBytes) return null
  try {
    const text = decoder.decode(data)
    const parsed = parseJson(text, anything)
    if (!parsed.ok || canonicalText(parsed.value, { nodes: 0 }) !== text) return null
    const out = schema.parse(parsed.value)
    return out.ok ? out.value : null
  } catch {
    return null
  }
}
