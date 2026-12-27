import { readArchive } from '../packages/archive'
import { digestHex } from '../packages/signature'
import { createPluginRuntime, type PortLike } from '@rchat/plugin/runtime'
import type { PluginEnvelope } from '@rchat/plugin/protocol'
import { isInspected, pluginPackageLimits, type ServicePackage } from './package'

const BLOCKED_WORKER_GLOBALS = [
  'fetch',
  'XMLHttpRequest',
  'WebSocket',
  'EventSource',
  'WebTransport',
  'importScripts',
  'Worker',
  'SharedWorker',
  'BroadcastChannel',
  'indexedDB',
  'caches',
  'navigator.locks',
  'navigator.storage',
  'RTC' + 'PeerConnection',
] as const

export const pluginWorkerBootstrap = (workerUrl: string) => `
const blocked = ${JSON.stringify(BLOCKED_WORKER_GLOBALS)};
for (const name of blocked) {
  const parts = name.split('.');
  let target = globalThis;
  for (let i = 0; i < parts.length - 1; i++) target = target?.[parts[i]];
  const key = parts[parts.length - 1];
  try { if (target && key in target) Object.defineProperty(target, key, { value: undefined, configurable: false, writable: false }); } catch {}
}
// The startup message may arrive while the module is loading.
let startup;
const hold = event => { event.stopImmediatePropagation(); startup ??= event; };
addEventListener('message', hold);
await import(${JSON.stringify(workerUrl)});
removeEventListener('message', hold);
if (startup) dispatchEvent(new MessageEvent('message', {data: startup.data, ports: startup.ports}));
`

export interface PluginWorker {
  postMessage(message: unknown, transfer?: Transferable[]): void
  terminate(): void
  addEventListener?(type: 'error' | 'messageerror', listener: (event: Event) => void): void
  removeEventListener?(type: 'error' | 'messageerror', listener: (event: Event) => void): void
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
  factory: PluginWorkerFactory = defaultWorker,
  current?: () => boolean
): Promise<ActivePlugin> {
  if (
    !isInspected(plugin) ||
    input.length > pluginPackageLimits.packed ||
    digestHex(input) !== plugin.hash
  )
    throw new Error('The plugin package changed after inspection.')
  const files = await readArchive(input, pluginPackageLimits)
  // An installation can be disabled or replaced while unpacking the archive.
  if (current && !current()) throw new Error('This plugin installation has changed.')
  const wasm = files.get('plugin.wasm')
  const workerSource = files.get('worker.js')
  if (!workerSource) throw new Error('The plugin worker is missing.')
  const bodySource = URL.createObjectURL(
    new Blob([new Uint8Array(workerSource).buffer as ArrayBuffer], { type: 'text/javascript' })
  )
  const source = URL.createObjectURL(
    new Blob([pluginWorkerBootstrap(bodySource)], { type: 'text/javascript' })
  )
  let worker: PluginWorker
  try {
    worker = factory(source, plugin.id)
  } catch (error) {
    URL.revokeObjectURL(source)
    URL.revokeObjectURL(bodySource)
    throw error
  }
  if (typeof MessageChannel !== 'function') {
    worker.terminate()
    URL.revokeObjectURL(source)
    URL.revokeObjectURL(bodySource)
    throw new Error('Plugin messaging is unavailable here.')
  }
  const channel = new MessageChannel()
  const port = channel.port1 as unknown as PortLike
  channel.port1.start()
  const runtime = createPluginRuntime({
    port,
    ...(wasm && {
      requestTimeoutMs: 5000,
      maxPending: 8,
      onRequestTimeout: () => shutdown(new Error('Rust plugin timed out.')),
    }),
  })
  let closed = false
  const shutdown = (reason?: Error) => {
    if (closed) return
    closed = true
    runtime.close(reason)
    channel.port1.close()
    worker.terminate()
    worker.removeEventListener?.('error', onWorkerFailure)
    worker.removeEventListener?.('messageerror', onWorkerFailure)
    URL.revokeObjectURL(source)
    URL.revokeObjectURL(bodySource)
  }
  const onWorkerFailure = () => shutdown(new Error('plugin worker failed'))
  worker.addEventListener?.('error', onWorkerFailure)
  worker.addEventListener?.('messageerror', onWorkerFailure)
  try {
    worker.postMessage(
      {
        type: 'rchat-port',
        version: 1,
        plugin: { id: plugin.id, hash: plugin.hash },
        port: channel.port2,
        ...(wasm && { wasm }),
      },
      wasm ? [channel.port2, wasm.buffer as ArrayBuffer] : [channel.port2]
    )
    if (wasm && (await runtime.call('rust.activate', null)) !== 1)
      throw new Error('Unsupported Rust plugin ABI.')
  } catch (error) {
    shutdown(error instanceof Error ? error : new Error(String(error)))
    throw error
  }
  return {
    plugin,
    runtime,
    close() {
      shutdown()
    },
  }
}

export type PluginMessage = PluginEnvelope
