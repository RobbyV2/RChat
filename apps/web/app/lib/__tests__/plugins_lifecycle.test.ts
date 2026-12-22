import { expect, test } from 'bun:test'
import { decodeEnvelope, encodeEnvelope } from '@rchat/plugin/protocol'
import { createPluginLifecycle } from '../plugins/lifecycle'
import { archive, inspection, pluginFiles } from './helpers/plugin_package'

const memory = () => {
  let value: string | null = null
  return {
    read: () => value,
    write: (_key: string, next: string | null) => {
      value = next
      return true
    },
  }
}

const workerFactory = () => ({
  postMessage(message: unknown) {
    const port = (message as { port: MessagePort }).port
    port.addEventListener('message', event => {
      const request = decodeEnvelope(new Uint8Array(event.data))
      port.postMessage(
        encodeEnvelope({
          op: 'reply',
          id: request.id,
          body: { ok: true, value: request.body },
          parts: [],
        })
      )
    })
    port.start()
  },
  terminate() {},
})

test('disable closes the running worker and revokes its persisted grants', async () => {
  const bytes = new Uint8Array(archive(pluginFiles()))
  const device = memory()
  const lifecycle = createPluginLifecycle({ device, inspection, workerFactory, now: () => 4 })
  await lifecycle.install(bytes)
  const running = await lifecycle.start(bytes)
  expect(running).not.toBeNull()
  expect(await running!.runtime.call('api.call', { path: '/api/ping' })).toEqual({
    path: '/api/ping',
  })
  expect(lifecycle.disable('translate')).toBe(true)
  expect(lifecycle.active('translate')).toBeNull()
  expect(await lifecycle.start(bytes)).toBeNull()
  expect(lifecycle.revoke('translate')).toBe(true)
  expect(lifecycle.active('translate')).toBeNull()
})
