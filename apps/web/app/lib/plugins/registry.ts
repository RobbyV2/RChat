import { randomHex } from '../bytes'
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
  readonly archives?: Pick<BlobStore, 'get' | 'put' | 'remove'>
  readonly current?: () => boolean
  readonly onArchiveError?: () => void
}

export interface InstalledPackage {
  readonly plugin: ServicePackage
  readonly record: InstalledPlugin
}

export const PLUGIN_STORE_KEY = 'rchat.plugins.v1'

type Storage = Pick<PluginRegistryOptions, 'device' | 'key' | 'archives' | 'onArchiveError'>
type Archive = Pick<InstalledPlugin, 'id' | 'hash' | 'archiveId'>

// Older installations used the digest alone. New ones get distinct keys
// even for identical files, so delayed cleanup cannot erase a reinstall.
const archiveKey = ({ id, hash, archiveId }: Archive, key = PLUGIN_STORE_KEY) =>
  JSON.stringify(archiveId ? ['plugin', key, id, hash, archiveId] : ['plugin', key, id, hash])

async function discard(record: Archive, store: PluginStore, options: Storage) {
  if (!options.archives) return
  try {
    const key = archiveKey(record, options.key)
    if (store.list().some(item => archiveKey(item, options.key) === key)) return
    await options.archives.remove(key)
  } catch {
    // The registry decision stands even if storage cannot reclaim the bytes.
    options.onArchiveError?.()
  }
}

export function pluginStore(options: Storage): PluginStore {
  const store = createPluginStore(options.device, options.key ?? PLUGIN_STORE_KEY, previous => {
    void discard(previous, store, options)
  })
  return store
}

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
  const store = pluginStore(options)
  const before = store.list()
  const bytes = new Uint8Array(input)
  const plugin = await inspectServices(bytes, options.inspection)
  const previous = before.find(record => record.id === plugin.id) ?? null
  const current = () =>
    (!options.current || options.current()) &&
    JSON.stringify(store.get(plugin.id)) === JSON.stringify(previous)
  if (!current()) throw new Error('This installation has ended.')

  // Repairing an existing archive preserves the exact installation, including
  // its timestamp, pin, grants and original storage key.
  const repair = previous?.hash === plugin.hash
  const candidate: Archive = repair
    ? previous
    : { id: plugin.id, hash: plugin.hash, archiveId: randomHex(16) }
  try {
    if (options.archives) {
      await options.archives.put(archiveKey(candidate, options.key), new Blob([bytes]), current)
      if (!current()) throw new Error('This installation has ended.')
      if (repair) return { plugin, record: previous }
    }
    const allowed = new Set([...plugin.required, ...plugin.optional])
    const grants = previous
      ? previous.grants.filter(grant => allowed.has(grant))
      : [...plugin.required]
    const record = store.install(
      {
        ...candidate,
        version: plugin.version,
        source: plugin.source,
        enabled: previous?.enabled ?? true,
        pinned: previous?.pinned ?? false,
        grants,
      },
      options.now ?? (() => time().now())
    )
    if (previous && !repair) void discard(previous, store, options)
    return { plugin, record }
  } catch (error) {
    await discard(candidate, store, options)
    throw error
  }
}

export function setPluginEnabled(
  id: string,
  enabled: boolean,
  options: Pick<PluginRegistryOptions, 'device' | 'key'>
): InstalledPlugin | null {
  const store = pluginStore(options)
  if (!store.setEnabled(id, enabled)) return null
  return store.get(id)
}

export function installedPlugin(
  id: string,
  options: Pick<PluginRegistryOptions, 'device' | 'key'>
): InstalledPlugin | null {
  return pluginStore(options).get(id)
}
