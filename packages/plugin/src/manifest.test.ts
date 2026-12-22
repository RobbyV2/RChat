import { expect, test } from 'bun:test'
import { ManifestError, parseManifest } from './manifest'

const valid = {
  id: 'demo',
  name: 'Demo',
  version: '1.0.0',
  min_app: '0.6.0',
  api: 1,
  license: 'MIT',
  permissions: { required: ['storage:local'], optional: [] },
  parts: { worker: 'worker.js' },
  files: { 'worker.js': 'a'.repeat(64) },
}

test('manifest parsing freezes a bounded plugin description', () => {
  const parsed = parseManifest(valid)
  expect(parsed.id).toBe('demo')
  expect(parsed.permissions.required).toEqual(['storage:local'])
  expect(Object.isFrozen(parsed)).toBe(true)
})

test('manifest parsing refuses unknown fields, unsafe ids and invalid file hashes', () => {
  for (const value of [
    { ...valid, extra: true },
    { ...valid, id: 'Bad' },
    { ...valid, files: { 'worker.js': 'bad' } },
    { ...valid, parts: { worker: 'other.js' } },
  ])
    expect(() => parseManifest(value)).toThrow(ManifestError)
})
