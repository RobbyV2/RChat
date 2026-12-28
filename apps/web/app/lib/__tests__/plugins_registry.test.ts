import { expect, test } from 'bun:test'
import { archive, inspection, pluginFiles } from './helpers/plugin_package'
import {
  installPluginPackage,
  installedPlugin,
  pluginArchive,
  pluginStore,
  setPluginEnabled,
} from '../plugins/registry'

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

const archived = () => {
  const files = new Map<string, Blob>()
  const device = memory()
  const archives = {
    async get(key: string) {
      return files.get(key) ?? null
    },
    async put(key: string, blob: Blob) {
      files.set(key, blob)
    },
    async remove(key: string) {
      files.delete(key)
    },
  }
  const options = { device, archives, inspection, now: () => 1 }
  return { files, options, store: pluginStore(options) }
}

test('an upgrade and uninstall release only the obsolete package in that registry', async () => {
  const { files, options, store } = archived()
  const other = { ...options, device: memory(), key: 'other-registry' }
  const bytes = archive(pluginFiles())
  const original = await installPluginPackage(bytes, options)
  const sibling = await installPluginPackage(bytes, other)
  const unrelated = new Blob(['unrelated'])
  files.set('unrelated', unrelated)
  const next = await installPluginPackage(archive(pluginFiles({ version: '1.3.0' })), options)
  expect(await pluginArchive(original.record, options)).toBeNull()
  expect(await pluginArchive(next.record, options)).not.toBeNull()
  expect(store.remove('translate', original.record)).toBe(false)
  expect(store.remove('translate', next.record)).toBe(true)
  expect(await pluginArchive(next.record, options)).toBeNull()
  expect(await pluginArchive(sibling.record, other)).toEqual(bytes)
  expect(files.get('unrelated')).toBe(unrelated)
  expect(files.size).toBe(2)
})

test('failed registry writes keep the installed archive and discard only a staged upgrade', async () => {
  const { files, options, store } = archived()
  const current = await installPluginPackage(archive(pluginFiles()), options)
  options.device.write = () => false
  await expect(
    installPluginPackage(archive(pluginFiles({ version: '1.3.0' })), options)
  ).rejects.toThrow()
  expect(store.remove('translate')).toBe(false)
  expect(store.get('translate')).toEqual(current.record)
  expect(await pluginArchive(current.record, options)).not.toBeNull()
  expect(files.size).toBe(1)
})

test('a slow upgrade cannot restore a removed plugin or replace a new grant decision', async () => {
  for (const change of ['remove', 'grant']) {
    const { files, options, store } = archived()
    const first = await installPluginPackage(archive(pluginFiles()), options)
    const started = Promise.withResolvers<void>()
    const finish = Promise.withResolvers<void>()
    options.archives.put = async (key, blob) => {
      started.resolve()
      await finish.promise
      files.set(key, blob)
    }
    const update = installPluginPackage(archive(pluginFiles({ version: '1.3.0' })), options)
    await started.promise
    if (change === 'remove') expect(store.remove('translate')).toBe(true)
    else expect(store.setGrants('translate', [])).toBe(true)
    finish.resolve()
    await expect(update).rejects.toThrow()
    if (change === 'remove') {
      expect(store.get('translate')).toBeNull()
      expect(files.size).toBe(0)
    } else {
      expect(store.get('translate')).toEqual({ ...first.record, grants: [] })
      expect(await pluginArchive(first.record, options)).not.toBeNull()
      expect(files.size).toBe(1)
    }
  }
})

test('delayed cleanup cannot remove an identical reinstall at the same timestamp', async () => {
  const { files, options, store } = archived()
  const bytes = archive(pluginFiles())
  const original = await installPluginPackage(bytes, options)
  const finish = Promise.withResolvers<void>()
  const cleaned = Promise.withResolvers<void>()
  options.archives.remove = async key => {
    await finish.promise
    files.delete(key)
    cleaned.resolve()
  }
  expect(store.remove('translate')).toBe(true)
  const next = await installPluginPackage(bytes, options)
  expect(store.remove('translate', original.record)).toBe(false)
  finish.resolve()
  await cleaned.promise
  expect(store.get('translate')).toEqual(next.record)
  expect(await pluginArchive(next.record, options)).toEqual(bytes)
  expect(files.size).toBe(1)
})

test('legacy archive keys remain readable and exact repairs keep their metadata and grants', async () => {
  const { files, options, store } = archived()
  const bytes = archive(pluginFiles())
  const { plugin } = await installPluginPackage(bytes, { device: memory(), inspection })
  const legacy = store.install(
    {
      id: plugin.id,
      version: plugin.version,
      hash: plugin.hash,
      pinned: true,
      enabled: false,
      grants: [],
      source: null,
    },
    () => 77
  )
  files.set(
    JSON.stringify(['plugin', 'rchat.plugins.v1', legacy.id, legacy.hash]),
    new Blob([new Uint8Array(bytes)])
  )
  expect(await pluginArchive(legacy, options)).toEqual(bytes)
  files.clear()
  expect((await installPluginPackage(bytes, options)).record).toEqual(legacy)
  expect(await pluginArchive(legacy, options)).toEqual(bytes)
  expect(store.remove('translate')).toBe(true)
  expect(files.size).toBe(0)
})

test('a concurrent identical update keeps the winning archive when the older writer finishes last', async () => {
  const { files, options, store } = archived()
  await installPluginPackage(archive(pluginFiles()), options)
  const update = archive(pluginFiles({ version: '1.3.0' }))
  const started = Promise.withResolvers<void>()
  const finish = Promise.withResolvers<void>()
  const slow = {
    ...options,
    archives: {
      ...options.archives,
      async put(key: string, blob: Blob) {
        started.resolve()
        await finish.promise
        files.set(key, blob)
      },
    },
  }
  const earlier = installPluginPackage(update, slow)
  await started.promise
  const winner = await installPluginPackage(update, options)
  finish.resolve()
  await expect(earlier).rejects.toThrow()
  expect(store.get('translate')).toEqual(winner.record)
  expect(await pluginArchive(winner.record, options)).toEqual(update)
  expect(files.size).toBe(1)
})

test('storage errors never discard the active copy or restore an uninstalled plugin', async () => {
  const { files, options } = archived()
  const saved = await installPluginPackage(archive(pluginFiles()), options)
  options.archives.put = async (key, blob) => {
    files.set(key, blob)
    throw new Error('storage unavailable')
  }
  await expect(
    installPluginPackage(archive(pluginFiles({ version: '1.3.0' })), options)
  ).rejects.toThrow()
  expect(await pluginArchive(saved.record, options)).not.toBeNull()
  expect(files.size).toBe(1)
  const failure = Promise.withResolvers<void>()
  const store = pluginStore({ ...options, onArchiveError: failure.resolve })
  options.archives.remove = async () => {
    throw new Error('storage unavailable')
  }
  expect(store.remove(saved.record.id)).toBe(true)
  await failure.promise
  expect(store.get(saved.record.id)).toBeNull()
})
