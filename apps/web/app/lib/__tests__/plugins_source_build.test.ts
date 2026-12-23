import { describe, expect, test } from 'bun:test'
import { readArchive } from '../packages/archive'
import { buildSourcePlugin, sourcePluginFileName } from '../plugins/build/source'

describe('browser plugin source builder', () => {
  test('creates a deterministic installable worker package', async () => {
    const result = buildSourcePlugin({
      id: 'source-example',
      name: 'Source example',
      version: '1.2.3',
      worker: "import { definePlugin } from '@rchat/plugin'\n",
    })
    const files = await readArchive(result.package, {
      entries: 10,
      packed: 1024 * 1024,
      unpacked: 1024 * 1024,
      maxFile: () => 1024 * 1024,
    })
    expect([...files.keys()]).toEqual(['BUILD.json', 'manifest.json', 'worker.js'])
    expect(new TextDecoder().decode(files.get('manifest.json'))).toContain('source-example')
    expect(files.get('worker.js')).toEqual(result.worker)
    expect(result.hash).toMatch(/^[0-9a-f]{64}$/)
    expect(sourcePluginFileName('source-example', '1.2.3')).toBe(
      'source-example-1.2.3.rchat-plugin'
    )
  })

  test('rejects empty and oversized workers and malformed manifests', () => {
    expect(() =>
      buildSourcePlugin({ id: 'source-example', name: 'Example', version: '1.0.0', worker: '' })
    ).toThrow('Worker source is required.')
    expect(() =>
      buildSourcePlugin({
        id: 'source-example',
        name: 'Example',
        version: '1.0.0',
        worker: 'x'.repeat(8 * 1024 * 1024 + 1),
      })
    ).toThrow('Worker source is too large.')
    expect(() =>
      buildSourcePlugin({ id: 'Bad ID', name: 'Example', version: '1.0.0', worker: 'export {}' })
    ).toThrow('id is invalid')
  })
})
