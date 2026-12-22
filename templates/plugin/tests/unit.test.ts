import { expect, test } from 'bun:test'
import { createPluginRuntime } from '@rchat/plugin/runtime'
import { createTestHost } from '@rchat/plugin-test'

test('the template plugin can use its host', async () => {
  const host = createTestHost()
  const runtime = createPluginRuntime({ port: host.port })
  const manifest = {
    id: 'example-plugin',
    name: 'Example plugin',
    version: '0.1.0',
    min_app: '0.6.0',
    api: 1 as const,
    license: 'MIT',
    permissions: { required: ['storage:local'], optional: [] },
    parts: { worker: 'worker.js' as const },
  }
  await expect(runtime.context(manifest).storage.get('missing')).resolves.toBeNull()
})
