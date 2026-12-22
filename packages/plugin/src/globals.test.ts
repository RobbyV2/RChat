import { expect, test } from 'bun:test'
import { hardenGlobals } from './globals'

test('hardenGlobals removes browser transports from a plugin sandbox', () => {
  const target: Record<string, unknown> = { fetch() {}, Worker() {}, safe: true }
  const removed = hardenGlobals(target)
  expect(removed).toEqual(['fetch', 'Worker'])
  expect(target.fetch).toBeUndefined()
  expect(target.Worker).toBeUndefined()
  expect(target.safe).toBe(true)
})
