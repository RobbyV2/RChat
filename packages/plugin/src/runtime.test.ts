import { expect, test } from 'bun:test'
import { encodeEnvelope } from './protocol'
import { createPluginRuntime, PluginRequestTimeoutError, type PortLike } from './runtime'

class TestPort implements PortLike {
  readonly sent: Uint8Array[] = []
  private readonly listeners = new Set<(event: { data: Uint8Array }) => void>()

  postMessage(message: Uint8Array) {
    this.sent.push(message)
  }

  addEventListener(_type: 'message', listener: (event: { data: Uint8Array }) => void) {
    this.listeners.add(listener)
  }

  removeEventListener(_type: 'message', listener: (event: { data: Uint8Array }) => void) {
    this.listeners.delete(listener)
  }

  deliver(data: Uint8Array) {
    for (const listener of this.listeners) listener({ data })
  }
}

test('runtime rejects a request after its deadline and clears it', async () => {
  const port = new TestPort()
  let timeouts = 0
  const runtime = createPluginRuntime({
    port,
    requestTimeoutMs: 5,
    onRequestTimeout: () => {
      timeouts++
    },
  })

  await expect(runtime.call('api.call', { path: '/slow' })).rejects.toBeInstanceOf(
    PluginRequestTimeoutError
  )
  expect(timeouts).toBe(1)
  runtime.close()
})

test('runtime closes on malformed worker messages and removes its listener', async () => {
  const port = new TestPort()
  const runtime = createPluginRuntime({ port, requestTimeoutMs: 0 })
  const pending = runtime.call('api.call', { path: '/bad' })

  port.deliver(new Uint8Array([0xff]))
  await expect(pending).rejects.toThrow('plugin sent an invalid message')
  await expect(runtime.call('api.call', { path: '/closed' })).rejects.toThrow(
    'plugin runtime is closed'
  )

  port.deliver(
    encodeEnvelope({ op: 'reply', id: 1, body: { ok: true, value: 'ignored' }, parts: [] })
  )
  expect(port.sent).toHaveLength(1)
})

test('runtime resolves a reply before its deadline', async () => {
  const port = new TestPort()
  const runtime = createPluginRuntime({ port, requestTimeoutMs: 10 })
  const pending = runtime.call('api.call', { path: '/fast' })
  port.deliver(
    encodeEnvelope({ op: 'reply', id: 1, body: { ok: true, value: 'ready' }, parts: [] })
  )
  await expect(pending).resolves.toBe('ready')
  runtime.close()
})

test('runtime removes a request when the transport rejects postMessage', async () => {
  const port = new TestPort()
  port.postMessage = () => {
    throw new Error('port is closed')
  }
  const runtime = createPluginRuntime({ port, requestTimeoutMs: 5 })

  await expect(runtime.call('api.call', { path: '/closed-port' })).rejects.toThrow('port is closed')
  runtime.close()
})
