import type { DeviceStore } from '../platform/device_store'
import { activatePlugin, type ActivePlugin, type PluginWorkerFactory } from './host'
import { inspectServices, type Inspection } from './package'
import {
  installPluginPackage,
  installedPlugin,
  setPluginEnabled,
  type InstalledPackage,
} from './registry'
import { createPluginStore } from './store'

export interface PluginLifecycleOptions {
  readonly device: DeviceStore
  readonly inspection: Inspection
  readonly key?: string
  readonly now?: () => number
  readonly workerFactory?: PluginWorkerFactory
}

export interface PluginLifecycle {
  install(input: Uint8Array): Promise<InstalledPackage>
  start(input: Uint8Array): Promise<ActivePlugin | null>
  stop(id: string): boolean
  disable(id: string): boolean
  revoke(id: string): boolean
  active(id: string): ActivePlugin | null
}

const storeKey = (options: PluginLifecycleOptions) => options.key ?? 'rchat.plugins.v1'

export function createPluginLifecycle(options: PluginLifecycleOptions): PluginLifecycle {
  const active = new Map<string, ActivePlugin>()
  const stop = (id: string) => {
    const running = active.get(id)
    if (!running) return false
    running.close()
    active.delete(id)
    return true
  }
  return {
    async install(input) {
      const inspected = await inspectServices(input, options.inspection)
      stop(inspected.id)
      return installPluginPackage(input, options)
    },
    async start(input) {
      const plugin = await inspectServices(input, options.inspection)
      const record = installedPlugin(plugin.id, options)
      if (!record || !record.enabled || record.hash !== plugin.hash) return null
      stop(plugin.id)
      const running = await activatePlugin(input, plugin, options.workerFactory)
      active.set(plugin.id, running)
      return running
    },
    stop,
    disable(id) {
      const stopped = stop(id)
      return setPluginEnabled(id, false, options) !== null || stopped
    },
    revoke(id) {
      const stopped = stop(id)
      const removed = createPluginStore(options.device, storeKey(options)).remove(id)
      return removed || stopped
    },
    active: id => active.get(id) ?? null,
  }
}
