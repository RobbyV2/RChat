import { inspectServices, type Inspection, type ServicePackage } from './package'
import { createPluginStore, type InstalledPlugin, type PluginStore } from './store'
import type { DeviceStore } from '../platform/device_store'
import { time } from '../platform/time'

export interface PluginRegistryOptions {
  readonly device: DeviceStore
  readonly key?: string
  readonly inspection: Inspection
  readonly now?: () => number
}

export interface InstalledPackage {
  readonly plugin: ServicePackage
  readonly record: InstalledPlugin
}

const KEY = 'rchat.plugins.v1'

const storeOf = (options: Pick<PluginRegistryOptions, 'device' | 'key'>): PluginStore =>
  createPluginStore(options.device, options.key ?? KEY)

export async function installPluginPackage(
  input: Uint8Array,
  options: PluginRegistryOptions
): Promise<InstalledPackage> {
  const plugin = await inspectServices(input, options.inspection)
  const store = storeOf(options)
  const previous = store.get(plugin.id)
  const allowed = new Set([...plugin.required, ...plugin.optional])
  const grants = previous
    ? [
        ...new Set(
          previous.grants.filter(grant => allowed.has(grant) || plugin.required.includes(grant))
        ),
      ]
    : [...plugin.required]
  const record = store.install(
    {
      id: plugin.id,
      version: plugin.version,
      hash: plugin.hash,
      source: plugin.source,
      enabled: previous?.enabled ?? true,
      pinned: previous?.pinned ?? false,
      grants,
    },
    options.now ?? (() => time().now())
  )
  return { plugin, record }
}

export function setPluginEnabled(
  id: string,
  enabled: boolean,
  options: Pick<PluginRegistryOptions, 'device' | 'key'>
): InstalledPlugin | null {
  const store = storeOf(options)
  if (!store.setEnabled(id, enabled)) return null
  return store.get(id)
}

export function installedPlugin(
  id: string,
  options: Pick<PluginRegistryOptions, 'device' | 'key'>
): InstalledPlugin | null {
  return storeOf(options).get(id)
}
