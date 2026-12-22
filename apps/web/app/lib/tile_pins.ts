import { arr, parseJson, str } from './schema'

const MAX_SAVED_PINS = 4
const savedPins = arr(str({ min: 1, max: 256 }), { max: MAX_SAVED_PINS })

export const MAX_TILE_PINS = MAX_SAVED_PINS

export function togglePin(pins: readonly string[], key: string, max = MAX_SAVED_PINS) {
  if (!key || max < 1) return [...pins]
  const current = [...new Set(pins.filter(Boolean))].slice(0, max)
  const index = current.indexOf(key)
  if (index >= 0) return current.filter((_, i) => i !== index)
  if (current.length < max) return [...current, key]
  return [...current.slice(1), key]
}

export const keepPins = (pins: readonly string[], keys: readonly string[], max = MAX_SAVED_PINS) =>
  [...new Set(pins)].filter(key => keys.includes(key)).slice(0, max)

export function readPins(raw: string | null, max = MAX_SAVED_PINS) {
  if (!raw || raw.length > 4096) return []
  const value = parseJson(raw, savedPins)
  return value.ok ? keepPins(value.value, value.value, max) : []
}

export const writePins = (pins: readonly string[]) => JSON.stringify(keepPins(pins, pins))
