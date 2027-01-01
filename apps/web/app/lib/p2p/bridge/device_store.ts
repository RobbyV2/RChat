import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs'
import { dirname } from 'node:path'
import type { DeviceStore } from '../../platform'
import { jsonOr, record, str } from '../../schema'

// Small secrets of the bridge process, kept in one file its user alone reads. Every write
// replaces the file whole.

const kept = record(str())

export const fileDeviceStore = (path: string): DeviceStore => {
  const load = (): Record<string, string> | null => {
    try {
      return jsonOr(readFileSync(path, 'utf8'), kept, null)
    } catch (error) {
      return (error as NodeJS.ErrnoException).code === 'ENOENT' ? {} : null
    }
  }
  const save = (all: Record<string, string>) => {
    try {
      mkdirSync(dirname(path), { recursive: true, mode: 0o700 })
      const next = `${path}.next`
      writeFileSync(next, JSON.stringify(all), { mode: 0o600 })
      renameSync(next, path)
      return true
    } catch {
      return false
    }
  }
  return {
    read: key => load()?.[key] ?? null,
    write: (key, value) => {
      const all = load()
      if (!all) return false
      if (value === null) delete all[key]
      else all[key] = value
      return save(all)
    },
  }
}
