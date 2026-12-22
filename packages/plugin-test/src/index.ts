import { decodeEnvelope, encodeEnvelope, type PluginEnvelope } from '@rchat/plugin/protocol'
import type { PortLike } from '@rchat/plugin/runtime'

export interface TestHostOptions {
  readonly api?: Record<string, unknown>
  readonly storage?: Record<string, unknown>
}

class TestPort implements PortLike {
  private listeners = new Set<(event: { data: Uint8Array }) => void>()
  private peer: TestPort | null = null
  connect(peer: TestPort) {
    this.peer = peer
  }
  postMessage(message: Uint8Array) {
    queueMicrotask(() => this.peer?.listeners.forEach(listener => listener({ data: message })))
  }
  addEventListener(_type: 'message', listener: (event: { data: Uint8Array }) => void) {
    this.listeners.add(listener)
  }
  removeEventListener(_type: 'message', listener: (event: { data: Uint8Array }) => void) {
    this.listeners.delete(listener)
  }
}

const pair = (): [TestPort, TestPort] => {
  const a = new TestPort()
  const b = new TestPort()
  a.connect(b)
  b.connect(a)
  return [a, b]
}

export function createTestHost(options: TestHostOptions = {}) {
  const [plugin, host] = pair()
  const api = options.api ?? {}
  const storage = new Map(Object.entries(options.storage ?? {}))
  host.addEventListener('message', event => {
    const message = decodeEnvelope(event.data)
    const body = message.body as Record<string, unknown>
    let value: unknown = null
    if (message.op === 'api.call') value = api[String(body.path)] ?? null
    if (message.op === 'storage.get') value = storage.get(String(body.key)) ?? null
    if (message.op === 'storage.set') storage.set(String(body.key), body.value)
    if (message.op === 'storage.remove') storage.delete(String(body.key))
    host.postMessage(
      encodeEnvelope({ op: 'reply', id: message.id, body: { ok: true, value }, parts: [] })
    )
  })
  return { port: plugin, storage, api }
}

export { decodeEnvelope, encodeEnvelope }
