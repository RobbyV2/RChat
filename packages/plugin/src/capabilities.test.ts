import { expect, test } from 'bun:test'
import { capabilitiesFor } from './capabilities'

test('only granted capability groups are present on the plugin context', () => {
  const ports = {
    api: { call: async () => null },
    storage: { get: async () => null, set: async () => {}, remove: async () => {} },
    ui: { toast: async () => {}, registerAction: () => () => {} },
    hooks: { on: () => () => {} },
  }
  const limited = capabilitiesFor(['storage:local'], ports)
  expect(limited.storage).toBe(ports.storage)
  expect(limited.api).toBeUndefined()
  expect(limited.ui).toBeUndefined()
  const broad = capabilitiesFor(['account:api', 'ui:actions', 'read:messages'], ports)
  expect(broad.api).toBe(ports.api)
  expect(broad.ui).toBe(ports.ui)
  expect(broad.hooks).toBe(ports.hooks)
})
