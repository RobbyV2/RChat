import { expect, test } from 'bun:test'
import { writePluginPackage } from './package_writer'

test('package writer emits a deterministic stored ZIP', () => {
  const entries = [
    { name: 'manifest.json', body: new TextEncoder().encode('{}') },
    { name: 'worker.js', body: new TextEncoder().encode('export default {}') },
  ]
  const first = writePluginPackage(entries)
  const second = writePluginPackage(entries)
  expect(first).toEqual(second)
  expect(new TextDecoder().decode(first)).toContain('manifest.json')
  expect(new TextDecoder().decode(first)).toContain('worker.js')
})
