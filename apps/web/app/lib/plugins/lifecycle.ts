import type { DeviceStore } from '../platform/device_store'
import { activatePlugin, type ActivePlugin, type PluginWorkerFactory } from './host'
import { inspectServices, type Inspection } from './package'
import { covers } from './permissions'
import {
  installPluginPackage,
  installedPlugin,
  PLUGIN_STORE_KEY,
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

export function createPluginLifecycle(options: PluginLifecycleOptions): PluginLifecycle {
  const active = new Map<string, ActivePlugin>()
  const pending = new Map<string, symbol>()
  const stop = (id: string) => {
    const starting = pending.delete(id)
    const running = active.get(id)
    if (!running) return starting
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
      if (
        !record?.enabled ||
        record.hash !== plugin.hash ||
        !plugin.required.every(p => covers(record.grants, p))
      )
        return null
      stop(plugin.id)
      const start = Symbol()
      pending.set(plugin.id, start)
      const current = () =>
        pending.get(plugin.id) === start &&
        JSON.stringify(installedPlugin(plugin.id, options)) === JSON.stringify(record)
      try {
        const running = await activatePlugin(input, plugin, options.workerFactory, current)
        if (!current()) {
          running.close()
          return null
        }
        active.set(plugin.id, running)
        return running
      } catch (error) {
        if (!current()) return null
        throw error
      } finally {
        if (pending.get(plugin.id) === start) pending.delete(plugin.id)
      }
    },
    stop,
    disable(id) {
      stop(id)
      return setPluginEnabled(id, false, options) !== null
    },
    revoke(id) {
      stop(id)
      return createPluginStore(options.device, options.key ?? PLUGIN_STORE_KEY).remove(id)
    },
    active: id => active.get(id) ?? null,
  }
}
