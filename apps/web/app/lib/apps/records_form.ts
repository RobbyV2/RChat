import { anything, arr, jsonObject, parseJson } from '../schema'
import type { AppRecord, Field } from './installed'
import { valueOf } from './records'

export type Draft = Record<string, unknown>

// datetime-local is a wall clock control. Preserve the seconds and milliseconds, and
// never turn an untouched timestamp into a fresh value in a different time zone.
export function draftInput(field: Field, value: unknown): unknown {
  if (value == null || field.type === 'doc') return value
  if (field.type === 'time' && typeof value === 'number') {
    const date = new Date(value)
    const local = new Date(value - date.getTimezoneOffset() * 60000)
    return Number.isFinite(local.getTime()) ? local.toISOString().slice(0, -1) : ''
  }
  if (field.type === 'list' || field.type === 'object') return JSON.stringify(value, null, 2)
  if (field.type === 'choice' && field.multiple) return value
  return String(value)
}

function parseInput(field: Field, input: unknown): unknown {
  if (input == null || input === '') return null
  if (field.type === 'doc') return input
  const text = String(input)
  switch (field.type) {
    case 'bool':
      return input === 'true'
    case 'time': {
      const time = new Date(text).getTime()
      if (!Number.isFinite(time)) throw new Error('Enter a date and time.')
      return time
    }
    case 'number': {
      const value = Number(text)
      if (!text.trim() || !Number.isFinite(value) || Math.abs(value) > Number.MAX_SAFE_INTEGER)
        throw new Error('Enter a number between −9,007,199,254,740,991 and 9,007,199,254,740,991.')
      if (field.min != null && value < field.min) throw new Error(`Enter at least ${field.min}.`)
      if (field.max != null && value > field.max) throw new Error(`Enter at most ${field.max}.`)
      return value
    }
    case 'choice':
      return input
    case 'list': {
      const list = parseJson(text, arr(anything))
      if (!list.ok) throw new Error('Enter a JSON array.')
      if (field.max != null && list.value.length > field.max)
        throw new Error(`Enter at most ${field.max} items.`)
      return list.value
    }
    case 'object': {
      const obj = parseJson(text, jsonObject)
      if (!obj.ok) throw new Error('Enter a JSON object.')
      return obj.value
    }
    case 'text':
    case 'markdown':
      if (field.max != null && [...text].length > field.max)
        throw new Error(`Use at most ${field.max} characters.`)
      return text
    default:
      return text.trim() || null
  }
}

// The server checks permissions for each supplied key, even unchanged values and nulls.
// Send only deliberate changes. Clearing an optional field is a null, never an omission.
export function recordPatch(fields: Field[], draft: Draft, record?: AppRecord) {
  const errors: Record<string, string> = {}
  const values: Draft = {}
  for (const field of fields) {
    const { name, required } = field
    const original = record ? valueOf(record, field) : field.default
    const changed = Object.hasOwn(draft, name)
    if (record && !changed) continue
    try {
      const value = changed ? parseInput(field, draft[name]) : original
      if (required && (value == null || value === '' || (Array.isArray(value) && !value.length)))
        throw new Error('This field is required.')
      if (!changed || (value == null && original == null)) continue
      if (JSON.stringify(value) !== JSON.stringify(original)) values[name] = value
    } catch (error) {
      errors[name] = error instanceof Error ? error.message : 'Check this value.'
    }
  }
  return { values, errors }
}
