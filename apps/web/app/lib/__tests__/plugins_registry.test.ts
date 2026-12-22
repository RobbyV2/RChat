import { expect, test } from 'bun:test'
import { archive, inspection, pluginFiles } from './helpers/plugin_package'
import { installPluginPackage, installedPlugin, setPluginEnabled } from '../plugins/registry'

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

test('installing a package inspects it before persisting its grants and hash', async () => {
  const device = memory()
  const installed = await installPluginPackage(new Uint8Array(archive(pluginFiles())), {
    device,
    inspection,
    now: () => 99,
  })
  expect(installed.plugin.id).toBe('translate')
  expect(installed.record).toMatchObject({ id: 'translate', version: '1.2.0', installedAt: 99 })
  expect(installed.record.grants).toEqual(['read:messages'])
  expect(installedPlugin('translate', { device })).toEqual(installed.record)
})

test('a disabled package stays disabled when a new version is installed', async () => {
  const device = memory()
  const options = { device, inspection, now: () => 1 }
  await installPluginPackage(new Uint8Array(archive(pluginFiles())), options)
  expect(setPluginEnabled('translate', false, { device })?.enabled).toBe(false)
  const updated = await installPluginPackage(
    new Uint8Array(archive(pluginFiles({ version: '1.3.0' }))),
    {
      ...options,
      now: () => 2,
    }
  )
  expect(updated.record).toMatchObject({ version: '1.3.0', enabled: false })
})
