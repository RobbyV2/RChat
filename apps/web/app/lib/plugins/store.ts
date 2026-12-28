import type { DeviceStore } from '../platform/device_store'
import { jsonOr, guarded } from '../schema'

const VERSION = 1
const MAX_PLUGINS = 24
const MAX_GRANTS = 128

export interface InstalledPlugin {
  readonly id: string
  readonly version: string
  readonly hash: string
  readonly archiveId?: string
  readonly source: string | null
  readonly enabled: boolean
  readonly pinned: boolean
  readonly grants: readonly string[]
  readonly installedAt: number
}

interface StoredState {
  version: 1
  plugins: InstalledPlugin[]
}

const validId = (value: unknown): value is string =>
  typeof value === 'string' && /^[a-z][a-z0-9-]{1,39}$/.test(value)
const validText = (value: unknown, max: number): value is string =>
  typeof value === 'string' && value.length > 0 && value.length <= max
const validRecord = (value: unknown): value is InstalledPlugin => {
  if (!value || typeof value !== 'object') return false
  const item = value as Record<string, unknown>
  return (
    validId(item.id) &&
    validText(item.version, 128) &&
    /^[a-f0-9]{64}$/.test(String(item.hash)) &&
    (item.archiveId === undefined ||
      (typeof item.archiveId === 'string' && /^[a-f0-9]{32}$/.test(item.archiveId))) &&
    (item.source === null || validText(item.source, 512)) &&
    typeof item.enabled === 'boolean' &&
    typeof item.pinned === 'boolean' &&
    Array.isArray(item.grants) &&
    item.grants.length <= MAX_GRANTS &&
    item.grants.every(grant => validText(grant, 260)) &&
    Number.isSafeInteger(item.installedAt) &&
    Number(item.installedAt) >= 0
  )
}

const storedState = guarded((value: unknown): value is StoredState => {
  if (!value || typeof value !== 'object') return false
  const state = value as Record<string, unknown>
  return state.version === VERSION && Array.isArray(state.plugins)
}, 'plugin state')

const parse = (raw: string | null): StoredState => {
  const state = jsonOr(raw, storedState, { version: VERSION, plugins: [] })
  const plugins = state.plugins.filter(validRecord)
  const unique = new Map(plugins.map(plugin => [plugin.id, plugin]))
  return { version: VERSION, plugins: [...unique.values()].slice(0, MAX_PLUGINS) }
}

export interface PluginStore {
  list(): readonly InstalledPlugin[]
  get(id: string): InstalledPlugin | null
  install(plugin: Omit<InstalledPlugin, 'installedAt'>, now: () => number): InstalledPlugin
  remove(id: string, expected?: InstalledPlugin): boolean
  setEnabled(id: string, enabled: boolean): boolean
  setGrants(id: string, grants: readonly string[]): boolean
  subscribe(listener: () => void): () => void
}

export function createPluginStore(
  device: DeviceStore,
  key: string,
  removed?: (record: InstalledPlugin) => void
): PluginStore {
  // A settings panel can stay open while a second tab, a different row or an
  // app changes the registry. Never write back an old copy of other grants.
  const read = () => parse(device.read(key)).plugins
  const listeners = new Set<() => void>()
  const save = (plugins: InstalledPlugin[]) => {
    if (!device.write(key, JSON.stringify({ version: VERSION, plugins }))) return false
    listeners.forEach(listener => listener())
    return true
  }
  const replace = (id: string, update: (plugin: InstalledPlugin) => InstalledPlugin) => {
    const plugins = read()
    const index = plugins.findIndex(plugin => plugin.id === id)
    if (index < 0) return false
    plugins[index] = update(plugins[index])
    return save(plugins)
  }
  return {
    list: read,
    get: id => read().find(plugin => plugin.id === id) ?? null,
    install(plugin, now) {
      const next: InstalledPlugin = Object.freeze({
        ...plugin,
        source: plugin.source ?? null,
        grants: Object.freeze([...new Set(plugin.grants)].slice(0, MAX_GRANTS)),
        installedAt: now(),
      })
      const plugins = read()
      const index = plugins.findIndex(item => item.id === next.id)
      if (index < 0 && plugins.length >= MAX_PLUGINS) throw new Error('plugin storage is full')
      if (index < 0) plugins.push(next)
      else plugins[index] = next
      if (!save(plugins)) throw new Error('Could not save this plugin on the device.')
      return next
    },
    remove(id, expected) {
      const current = read()
      const previous = current.find(plugin => plugin.id === id)
      if (!previous || (expected && JSON.stringify(previous) !== JSON.stringify(expected)))
        return false
      if (!save(current.filter(plugin => plugin.id !== id))) return false
      removed?.(previous)
      return true
    },
    setEnabled(id, enabled) {
      return replace(id, plugin => ({ ...plugin, enabled }))
    },
    setGrants(id, grants) {
      return replace(id, plugin => ({
        ...plugin,
        grants: Object.freeze([...new Set(grants)].slice(0, MAX_GRANTS)),
      }))
    },
    subscribe(listener) {
      listeners.add(listener)
      const unwatch = device.watch?.(key, listener)
      return () => {
        listeners.delete(listener)
        unwatch?.()
      }
    },
  }
}
