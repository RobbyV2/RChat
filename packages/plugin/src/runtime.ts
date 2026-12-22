import { decodeEnvelope, encodeEnvelope, type PluginEnvelope } from './protocol'
import type { PluginContext, PluginDefinition } from './dto'
import { hardenGlobals } from './globals'
import { capabilitiesFor } from './capabilities'
import { PluginMeter, type Budget } from './meter'

export interface PortLike {
  postMessage(message: Uint8Array): void
  addEventListener(type: 'message', listener: (event: { data: Uint8Array }) => void): void
  removeEventListener?(type: 'message', listener: (event: { data: Uint8Array }) => void): void
}

export interface RuntimeOptions {
  readonly port: PortLike
  readonly globals?: Record<string, unknown>
  readonly maxPending?: number
  readonly budget?: Budget
}

export function createPluginRuntime(options: RuntimeOptions) {
  const pending = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>()
  const listeners = new Map<string, Set<(value: unknown) => unknown | Promise<unknown>>>()
  const maxPending = options.maxPending ?? 1000
  const meter = options.budget ? new PluginMeter(options.budget) : null
  let nextId = 1
  let closed = false
  const onMessage = async (event: { data: Uint8Array }) => {
    const message = decodeEnvelope(event.data)
    const waiter = pending.get(message.id)
    if (waiter) {
      pending.delete(message.id)
      const body = message.body as { ok?: boolean; value?: unknown; error?: string }
      if (body?.ok === false) waiter.reject(new Error(body.error || 'plugin request failed'))
      else waiter.resolve(body?.value)
      return
    }
    if (message.op !== 'event') return
    const body = message.body as { point?: string; value?: unknown }
    for (const handler of listeners.get(body?.point || '') ?? []) await handler(body?.value)
  }
  options.port.addEventListener('message', event => void onMessage(event))
  if (options.globals) hardenGlobals(options.globals)
  const call = <T>(op: string, body: unknown): Promise<T> => {
    if (closed) return Promise.reject(new Error('plugin runtime is closed'))
    if (pending.size >= maxPending)
      return Promise.reject(new Error('plugin message budget exceeded'))
    const id = nextId++
    const encoded = encodeEnvelope({ op, id, body, parts: [] })
    try {
      meter?.consume(encoded.byteLength)
    } catch (error) {
      return Promise.reject(error)
    }
    return new Promise<T>((resolve, reject) => {
      pending.set(id, { resolve, reject })
      options.port.postMessage(encoded)
    })
  }
  const context = (manifest: PluginContext['plugin']): PluginContext => {
    const ports = {
      api: {
        call: <T = unknown>(path: string, input?: unknown) => call<T>('api.call', { path, input }),
      },
      storage: {
        get: <T = unknown>(key: string) => call<T | null>('storage.get', { key }),
        set: (key: string, value: unknown) =>
          call('storage.set', { key, value }).then(() => undefined),
        remove: (key: string) => call('storage.remove', { key }).then(() => undefined),
      },
      ui: {
        toast: (message: string) => call('ui.toast', { message }).then(() => undefined),
        registerAction: (id: string, label: string, _run: () => void | Promise<void>) => {
          void call('ui.action.register', { id, label })
          return () => void call('ui.action.remove', { id })
        },
      },
      hooks: {
        on: (point: string, handler: (value: unknown) => unknown | Promise<unknown>) => {
          const set = listeners.get(point) ?? new Set()
          set.add(handler)
          listeners.set(point, set)
          return () => set.delete(handler)
        },
      },
    }
    return Object.freeze({
      plugin: manifest,
      ...capabilitiesFor(manifest.permissions.required, ports),
    })
  }
  const activate = async (definition: PluginDefinition) =>
    definition.activate(context(definition.manifest))
  return {
    activate,
    call,
    context,
    close: () => {
      if (closed) return
      closed = true
      pending.forEach(waiter => waiter.reject(new Error('plugin runtime is closed')))
      pending.clear()
    },
  }
}
