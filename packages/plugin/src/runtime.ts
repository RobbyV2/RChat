import { decodeEnvelope, encodeEnvelope, type PluginEnvelope } from './protocol'
import type { PluginContext, PluginDefinition } from './dto'
import { hardenGlobals } from './globals'

export interface PortLike {
  postMessage(message: Uint8Array): void
  addEventListener(type: 'message', listener: (event: { data: Uint8Array }) => void): void
  removeEventListener?(type: 'message', listener: (event: { data: Uint8Array }) => void): void
}

export interface RuntimeOptions {
  readonly port: PortLike
  readonly globals?: Record<string, unknown>
  readonly maxPending?: number
}

export function createPluginRuntime(options: RuntimeOptions) {
  const pending = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>()
  const listeners = new Map<string, Set<(value: unknown) => unknown | Promise<unknown>>>()
  const maxPending = options.maxPending ?? 1000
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
    return new Promise<T>((resolve, reject) => {
      pending.set(id, { resolve, reject })
      options.port.postMessage(encodeEnvelope({ op, id, body, parts: [] }))
    })
  }
  const context = (manifest: PluginContext['plugin']): PluginContext => ({
    plugin: manifest,
    api: { call: (path, input) => call('api.call', { path, input }) },
    storage: {
      get: key => call('storage.get', { key }),
      set: (key, value) => call('storage.set', { key, value }).then(() => undefined),
      remove: key => call('storage.remove', { key }).then(() => undefined),
    },
    ui: {
      toast: message => call('ui.toast', { message }).then(() => undefined),
      registerAction: (id, label, run) => {
        void call('ui.action.register', { id, label })
        return () => void call('ui.action.remove', { id })
      },
    },
    hooks: {
      on: (point, handler) => {
        const set = listeners.get(point) ?? new Set()
        set.add(handler)
        listeners.set(point, set)
        return () => set.delete(handler)
      },
    },
  })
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
