import type { DeviceStore } from '../platform/device_store'

const VERSION = 1
const MAX_PLUGINS = 24
const MAX_GRANTS = 128

export interface InstalledPlugin {
  readonly id: string
  readonly version: string
  readonly hash: string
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

const parse = (raw: string | null): StoredState => {
  if (!raw) return { version: VERSION, plugins: [] }
  try {
    const value: unknown = JSON.parse(raw)
    if (!value || typeof value !== 'object') throw new Error('invalid state')
    const state = value as Record<string, unknown>
    if (state.version !== VERSION || !Array.isArray(state.plugins)) throw new Error('invalid state')
    const plugins = state.plugins.filter(validRecord)
    const unique = new Map(plugins.map(plugin => [plugin.id, plugin]))
    return { version: VERSION, plugins: [...unique.values()].slice(0, MAX_PLUGINS) }
  } catch {
    return { version: VERSION, plugins: [] }
  }
}

export interface PluginStore {
  list(): readonly InstalledPlugin[]
  get(id: string): InstalledPlugin | null
  install(plugin: Omit<InstalledPlugin, 'installedAt'>, now: () => number): InstalledPlugin
  remove(id: string): boolean
  setEnabled(id: string, enabled: boolean): boolean
  setGrants(id: string, grants: readonly string[]): boolean
  subscribe(listener: () => void): () => void
}

export function createPluginStore(device: DeviceStore, key: string): PluginStore {
  let state = parse(device.read(key))
  const listeners = new Set<() => void>()
  const save = () => {
    device.write(key, JSON.stringify(state))
    listeners.forEach(listener => listener())
  }
  const replace = (id: string, update: (plugin: InstalledPlugin) => InstalledPlugin) => {
    const index = state.plugins.findIndex(plugin => plugin.id === id)
    if (index < 0) return false
    const plugins = state.plugins.slice()
    plugins[index] = update(plugins[index])
    state = { ...state, plugins }
    save()
    return true
  }
  return {
    list: () => state.plugins,
    get: id => state.plugins.find(plugin => plugin.id === id) ?? null,
    install(plugin, now) {
      const next: InstalledPlugin = Object.freeze({
        ...plugin,
        source: plugin.source ?? null,
        grants: Object.freeze([...new Set(plugin.grants)].slice(0, MAX_GRANTS)),
        installedAt: now(),
      })
      const index = state.plugins.findIndex(item => item.id === next.id)
      if (index < 0 && state.plugins.length >= MAX_PLUGINS)
        throw new Error('plugin storage is full')
      const plugins = state.plugins.slice()
      if (index < 0) plugins.push(next)
      else plugins[index] = next
      state = { ...state, plugins }
      save()
      return next
    },
    remove(id) {
      const plugins = state.plugins.filter(plugin => plugin.id !== id)
      if (plugins.length === state.plugins.length) return false
      state = { ...state, plugins }
      save()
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
      return () => listeners.delete(listener)
    },
  }
}
