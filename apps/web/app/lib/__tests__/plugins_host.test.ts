import { expect, test } from 'bun:test'
import { decodeEnvelope, encodeEnvelope } from '@rchat/plugin/protocol'
import { activatePlugin, pluginWorkerBootstrap } from '../plugins/host'
import { archive, pluginFiles, samplePlugin } from './helpers/plugin_package'

test('plugin host activates a worker through a transferred message port', async () => {
  let seenSource = ''
  let startup: { type: string; version: number; plugin: { id: string; hash: string } } | null = null
  let terminated = false
  const plugin = await samplePlugin()
  const active = await activatePlugin(archive(pluginFiles()), plugin, (source, id) => {
    seenSource = source
    expect(id).toBe('translate')
    return {
      postMessage(message: unknown) {
        const value = message as {
          type: string
          version: number
          plugin: { id: string; hash: string }
          port: MessagePort
        }
        startup = value
        const port = value.port
        port.addEventListener('message', event => {
          const request = decodeEnvelope(new Uint8Array(event.data))
          port.postMessage(
            encodeEnvelope({
              op: 'reply',
              id: request.id,
              body: { ok: true, value: { path: request.body } },
              parts: [],
            })
          )
        })
        port.start()
      },
      terminate() {
        terminated = true
      },
    }
  })
  expect(await active.runtime.call('api.call', { path: '/api/ping' })).toEqual({
    path: { path: '/api/ping' },
  })
  active.close()
  expect(startup).toMatchObject({
    type: 'rchat-port',
    version: 1,
    plugin: { id: 'translate', hash: plugin.hash },
  })
  expect(seenSource.startsWith('blob:')).toBe(true)
  expect(terminated).toBe(true)
  let failed = false
  try {
    await active.runtime.call('api.call', { path: '/api/closed' })
  } catch (error) {
    failed = error instanceof Error && error.message === 'plugin runtime is closed'
  }
  expect(failed).toBe(true)
})

test('activation never fetches a package or worker from the network', async () => {
  const original = globalThis.fetch
  let calls = 0
  globalThis.fetch = (async () => {
    calls += 1
    throw new Error('network access is forbidden')
  }) as typeof fetch
  try {
    const plugin = await samplePlugin()
    const active = await activatePlugin(archive(pluginFiles()), plugin, () => ({
      postMessage() {},
      terminate() {},
    }))
    active.close()
    expect(calls).toBe(0)
  } finally {
    globalThis.fetch = original
  }
})

test('worker bootstrap removes ambient network and cross-worker globals before import', () => {
  const source = pluginWorkerBootstrap('blob:worker')
  expect(source).toContain('fetch')
  expect(source).toContain('WebSocket')
  expect(source).toContain('RTCPeerConnection')
  expect(source).toContain('await import(\"blob:worker\")')
})

test('worker startup refuses a package that changed after inspection', async () => {
  const plugin = await samplePlugin()
  let failed = false
  try {
    await activatePlugin(archive(pluginFiles({ name: 'Changed' })), plugin, () => ({
      postMessage() {},
      terminate() {},
    }))
  } catch (error) {
    failed =
      error instanceof Error && error.message === 'The plugin package changed after inspection.'
  }
  expect(failed).toBe(true)
})

test('worker crashes reject pending calls and clean up the active plugin', async () => {
  const plugin = await samplePlugin()
  let failed: ((event: Event) => void) | undefined
  let terminated = false
  const active = await activatePlugin(archive(pluginFiles()), plugin, () => ({
    postMessage() {},
    terminate() {
      terminated = true
    },
    addEventListener(type, listener) {
      if (type === 'error') failed = listener
    },
    removeEventListener() {},
  }))

  const pending = active.runtime.call('api.call', { path: '/never' })
  failed?.(new Event('error'))
  await expect(pending).rejects.toThrow('plugin worker failed')
  expect(terminated).toBe(true)
  await expect(active.runtime.call('api.call', { path: '/closed' })).rejects.toThrow(
    'plugin runtime is closed'
  )
})
