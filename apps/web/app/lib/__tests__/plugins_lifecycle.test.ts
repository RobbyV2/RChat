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

test('disable closes the running worker and revoke removes the installation', async () => {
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

test('an update requesting another permission cannot use the previous approval', async () => {
  const lifecycle = createPluginLifecycle({ device: memory(), inspection, workerFactory })
  const first = archive(pluginFiles())
  const update = archive(
    pluginFiles({ version: '1.3.0', permissions: { required: ['ui:slots'], optional: [] } })
  )
  await lifecycle.install(first)
  expect(await lifecycle.start(first)).not.toBeNull()
  await lifecycle.install(update)
  expect(await lifecycle.start(update)).toBeNull()
  expect(lifecycle.active('translate')).toBeNull()
})

test('revoking while a worker starts closes it before it becomes active', async () => {
  const bytes = archive(pluginFiles())
  let stopped = 0
  const lifecycle = createPluginLifecycle({
    device: memory(),
    inspection,
    workerFactory: () => ({
      postMessage() {
        lifecycle.revoke('translate')
      },
      terminate() {
        stopped++
      },
    }),
  })
  await lifecycle.install(bytes)
  expect(await lifecycle.start(bytes)).toBeNull()
  expect(stopped).toBe(1)
  expect(lifecycle.active('translate')).toBeNull()
  expect(await lifecycle.start(bytes)).toBeNull()
})

test('a failure to persist disablement or revocation still stops the worker and reports failure', async () => {
  for (const action of ['disable', 'revoke'] as const) {
    const device = memory()
    const bytes = archive(pluginFiles())
    const lifecycle = createPluginLifecycle({ device, inspection, workerFactory })
    await lifecycle.install(bytes)
    expect(await lifecycle.start(bytes)).not.toBeNull()
    device.write = () => false
    expect(lifecycle[action]('translate')).toBe(false)
    expect(lifecycle.active('translate')).toBeNull()
  }
})
