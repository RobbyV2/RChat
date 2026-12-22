import { describe, expect, test } from 'bun:test'
import { createPluginRuntime } from '@rchat/plugin/runtime'
import { createTestHost } from './index'

test('the host answers API and storage calls through the protocol', async () => {
  const host = createTestHost({ api: { '/api/ping': { ok: true } }, storage: { theme: 'dark' } })
  const runtime = createPluginRuntime({ port: host.port })
  const manifest = {
    id: 'demo',
    name: 'Demo',
    version: '1.0.0',
    min_app: '0.6.0',
    api: 1 as const,
    license: 'MIT',
    permissions: { required: ['account:api', 'storage:local', 'ui:actions'], optional: [] },
    parts: { worker: 'worker.js' as const },
  }
  const context = runtime.context(manifest)
  await expect(context.api.call('/api/ping')).resolves.toEqual({ ok: true })
  await expect(context.storage.get('theme')).resolves.toBe('dark')
  await context.storage.set('theme', 'light')
  await expect(context.storage.get('theme')).resolves.toBe('light')
  await context.storage.remove('theme')
  await expect(context.storage.get('theme')).resolves.toBeNull()
})
