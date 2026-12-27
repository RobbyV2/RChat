import {
  inspectServices,
  pluginPackageLimits,
  type Inspection,
  type ServicePackage,
} from './package'
import { createPluginStore, type InstalledPlugin, type PluginStore } from './store'
import type { BlobStore } from '../platform/blobs'
import type { DeviceStore } from '../platform/device_store'
import { time } from '../platform/time'

export interface PluginRegistryOptions {
  readonly device: DeviceStore
  readonly key?: string
  readonly inspection: Inspection
  readonly now?: () => number
  readonly archives?: Pick<BlobStore, 'get' | 'put'>
  readonly current?: () => boolean
}

export interface InstalledPackage {
  readonly plugin: ServicePackage
  readonly record: InstalledPlugin
}

export const PLUGIN_STORE_KEY = 'rchat.plugins.v1'

const storeOf = (options: Pick<PluginRegistryOptions, 'device' | 'key'>): PluginStore =>
  createPluginStore(options.device, options.key ?? PLUGIN_STORE_KEY)

// The archive alone never authorizes running a worker. The caller checks the
// current installation and re-inspects the bytes against its exact digest.
const archiveKey = ({ id, hash }: Pick<InstalledPlugin, 'id' | 'hash'>, key = PLUGIN_STORE_KEY) =>
  JSON.stringify(['plugin', key, id, hash])

export async function pluginArchive(
  record: InstalledPlugin,
  options: Pick<PluginRegistryOptions, 'archives' | 'key'>
) {
  const file = await options.archives?.get(archiveKey(record, options.key))
  if (!file || file.size > pluginPackageLimits.packed) return null
  return new Uint8Array(await file.arrayBuffer())
}

export async function installPluginPackage(
  input: Uint8Array,
  options: PluginRegistryOptions
): Promise<InstalledPackage> {
  if (input.length > pluginPackageLimits.packed) throw new Error('Choose a smaller plugin package.')
  const bytes = new Uint8Array(input)
  const plugin = await inspectServices(bytes, options.inspection)
  if (options.current && !options.current()) throw new Error('This installation has ended.')
  if (options.archives) {
    await options.archives.put(archiveKey(plugin, options.key), new Blob([bytes]), options.current)
    if (options.current && !options.current()) throw new Error('This installation has ended.')
  }
  const store = storeOf(options)
  const previous = store.get(plugin.id)
  // Restoring a missing local archive must not rewrite the existing
  // installation's source, timestamp, pin or permission choices.
  if (options.archives && previous?.hash === plugin.hash) return { plugin, record: previous }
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
