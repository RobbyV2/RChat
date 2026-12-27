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

export class PluginRequestTimeoutError extends Error {
  constructor() {
    super('plugin request timed out')
    this.name = 'PluginRequestTimeoutError'
  }
}

export interface RuntimeOptions {
  readonly port: PortLike
  readonly globals?: Record<string, unknown>
  readonly maxPending?: number
  readonly budget?: Budget
  /** Maximum time a host request may wait for a worker reply. Set to 0 to disable. */
  readonly requestTimeoutMs?: number
  readonly onRequestTimeout?: () => void
}

export function createPluginRuntime(options: RuntimeOptions) {
  const pending = new Map<
    number,
    {
      resolve(value: unknown): void
      reject(error: Error): void
      timer?: ReturnType<typeof setTimeout>
    }
  >()
  const listeners = new Map<string, Set<(value: unknown) => unknown | Promise<unknown>>>()
  const maxPending = options.maxPending ?? 1000
  const requestTimeoutMs = options.requestTimeoutMs ?? 30_000
  if (!Number.isFinite(requestTimeoutMs) || requestTimeoutMs < 0)
    throw new RangeError('requestTimeoutMs must be a non-negative finite number')
  const meter = options.budget ? new PluginMeter(options.budget) : null
  let nextId = 1
  let closed = false
  const onMessage = async (event: { data: Uint8Array }) => {
    let message: PluginEnvelope
    try {
      message = decodeEnvelope(event.data)
    } catch {
      close(new Error('plugin sent an invalid message'))
      return
    }
    const waiter = pending.get(message.id)
    if (waiter) {
      pending.delete(message.id)
      if (waiter.timer !== undefined) clearTimeout(waiter.timer)
      const body = message.body as { ok?: boolean; value?: unknown; error?: string }
      if (body?.ok === false) waiter.reject(new Error(body.error || 'plugin request failed'))
      else waiter.resolve(body?.value)
      return
    }
    if (message.op !== 'event') return
    const body = message.body as { point?: string; value?: unknown }
    for (const handler of listeners.get(body?.point || '') ?? []) await handler(body?.value)
  }
  if (options.globals) hardenGlobals(options.globals)
  let listener: (event: { data: Uint8Array }) => void = () => undefined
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
      const timer =
        requestTimeoutMs > 0
          ? setTimeout(() => {
              const waiter = pending.get(id)
              if (!waiter) return
              pending.delete(id)
              waiter.reject(new PluginRequestTimeoutError())
              options.onRequestTimeout?.()
            }, requestTimeoutMs)
          : undefined
      pending.set(id, { resolve, reject, timer })
      try {
        options.port.postMessage(encoded)
      } catch (error) {
        pending.delete(id)
        if (timer !== undefined) clearTimeout(timer)
        reject(error instanceof Error ? error : new Error(String(error)))
      }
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
          void _run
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
  const close = (reason: Error = new Error('plugin runtime is closed')) => {
    if (closed) return
    closed = true
    options.port.removeEventListener?.('message', listener)
    pending.forEach(waiter => {
      if (waiter.timer !== undefined) clearTimeout(waiter.timer)
      waiter.reject(reason)
    })
    pending.clear()
  }
  listener = event => void onMessage(event)
  options.port.addEventListener('message', listener)
  return {
    activate,
    call,
    context,
    close,
  }
}
