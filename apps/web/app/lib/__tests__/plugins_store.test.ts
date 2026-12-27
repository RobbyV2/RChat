import { expect, test } from 'bun:test'
import { createPluginStore } from '../plugins/store'

const memory = (initial: string | null = null) => {
  let value = initial
  return {
    read: () => value,
    write: (_key: string, next: string | null) => {
      value = next
      return true
    },
  }
}
const plugin = {
  id: 'demo',
  version: '1.0.0',
  hash: 'a'.repeat(64),
  source: null,
  enabled: true,
  pinned: false,
  grants: ['ui:slots'],
  installedAt: 1,
}

test('plugin store persists installs and settings defensively', () => {
  const device = memory()
  const first = createPluginStore(device, 'plugins')
  const changes: number[] = []
  first.subscribe(() => changes.push(first.list().length))
  first.install(plugin, () => 42)
  expect(first.get('demo')).toMatchObject({ id: 'demo', installedAt: 42 })
  expect(changes).toEqual([1])
  first.setEnabled('demo', false)
  first.setGrants('demo', ['ui:slots', 'ui:slots', 'read:messages'])
  const second = createPluginStore(device, 'plugins')
  expect(second.get('demo')).toMatchObject({
    enabled: false,
    grants: ['ui:slots', 'read:messages'],
  })
})

test('invalid and duplicate stored records are discarded', () => {
  const device = memory(
    JSON.stringify({
      version: 1,
      plugins: [{ id: 'bad!', version: 1 }, { ...plugin }, { ...plugin, enabled: false }],
    })
  )
  const store = createPluginStore(device, 'plugins')
  expect(store.list()).toHaveLength(1)
  expect(store.get('demo')?.enabled).toBe(false)
})

test('different panels always edit current grants and cannot restore a removed plugin', () => {
  const device = memory()
  const settings = createPluginStore(device, 'plugins')
  settings.install(plugin, () => 1)
  settings.install({ ...plugin, id: 'other' }, () => 2)
  const app = createPluginStore(device, 'plugins')
  app.setGrants('other', [])
  app.remove('demo')
  expect(settings.setEnabled('demo', true)).toBe(false)
  expect(settings.setEnabled('other', false)).toBe(true)
  expect(app.get('other')).toMatchObject({ grants: [], enabled: false })
  expect(app.get('demo')).toBeNull()
  expect(settings.list().map(p => p.id)).toEqual(['other'])
})

test('a storage failure never looks like a successful install, pause or revocation', () => {
  const device = memory()
  const store = createPluginStore(device, 'plugins')
  store.install(plugin, () => 1)
  device.write = () => false
  expect(store.setEnabled('demo', false)).toBe(false)
  expect(store.remove('demo')).toBe(false)
  expect(store.get('demo')?.enabled).toBe(true)
  expect(() => store.install({ ...plugin, id: 'other' }, () => 2)).toThrow('Could not save')
  expect(store.get('other')).toBeNull()
})
