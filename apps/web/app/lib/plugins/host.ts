import { readArchive } from '../packages/archive'
import { digestHex } from '../packages/signature'
import { createPluginRuntime, type PortLike } from '@rchat/plugin/runtime'
import type { PluginEnvelope } from '@rchat/plugin/protocol'
import type { ServicePackage } from './package'

const limits = {
  entries: 200,
  packed: 20 * 1024 * 1024,
  unpacked: 50 * 1024 * 1024,
  maxFile: (name: string) =>
    name === 'worker.js' ? 8 * 1024 * 1024 : name === 'manifest.json' ? 64 * 1024 : null,
}

export interface PluginWorker {
  postMessage(message: unknown, transfer?: Transferable[]): void
  terminate(): void
}

export type PluginWorkerFactory = (source: string, id: string) => PluginWorker

export interface ActivePlugin {
  readonly plugin: ServicePackage
  readonly runtime: ReturnType<typeof createPluginRuntime>
  close(): void
}

const defaultWorker = (source: string, id: string): PluginWorker => {
  if (typeof Worker !== 'function') throw new Error('Plugin workers are unavailable here.')
  return new Worker(source, { type: 'module', name: `plugin:${id}` })
}

export async function activatePlugin(
  input: Uint8Array,
  plugin: ServicePackage,
  factory: PluginWorkerFactory = defaultWorker
): Promise<ActivePlugin> {
  if (digestHex(input) !== plugin.hash)
    throw new Error('The plugin package changed after inspection.')
  const files = await readArchive(input, limits)
  const workerSource = files.get('worker.js')
  if (!workerSource) throw new Error('The plugin worker is missing.')
  const source = URL.createObjectURL(
    new Blob([new Uint8Array(workerSource).buffer as ArrayBuffer], { type: 'text/javascript' })
  )
  const worker = factory(source, plugin.id)
  if (typeof MessageChannel !== 'function') {
    worker.terminate()
    URL.revokeObjectURL(source)
    throw new Error('Plugin messaging is unavailable here.')
  }
  const channel = new MessageChannel()
  const port = channel.port1 as unknown as PortLike
  channel.port1.start()
  worker.postMessage(
    {
      type: 'rchat-port',
      version: 1,
      plugin: { id: plugin.id, hash: plugin.hash },
      port: channel.port2,
    },
    [channel.port2]
  )
  const runtime = createPluginRuntime({ port })
  let closed = false
  return {
    plugin,
    runtime,
    close() {
      if (closed) return
      closed = true
      runtime.close()
      channel.port1.close()
      worker.terminate()
      URL.revokeObjectURL(source)
    },
  }
}

export type PluginMessage = PluginEnvelope
