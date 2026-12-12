import { expect, test } from 'bun:test'
import { Refused } from '../refusal'
import { readArchive } from '../packages/archive'
import { readCanonical } from '../packages/value'
import { anything } from '../schema'
import { b64u, utf8 } from '../p2p/canonical'
import { publicOf } from '../p2p/keys'
import { inspectServices, isInspected } from '../plugins/package'
import { archive, inspection, pluginFiles, samplePlugin, worker } from './helpers/plugin_package'

const refused = async (job: Promise<unknown>) => {
  const result = await job.catch((e: unknown) => e)
  expect(result instanceof Refused).toBe(true)
}

test('both ZIP directories, paths, compression limits and checksums agree', async () => {
  const read = (bytes: Uint8Array) =>
    readArchive(bytes, {
      entries: 2,
      packed: 2048,
      unpacked: 32,
      maxFile: () => 24,
    })
  for (const deflate of [false, true]) {
    const bytes = archive([['a/b', worker]], deflate)
    expect((await read(bytes)).get('a/b')).toEqual(worker)
    for (const at of [0, 8, 14, 18, 22, 26, 30, bytes.length - 1]) {
      const changed = bytes.slice()
      changed[at] ^= 1
      await refused(read(changed))
    }
  }
  for (const name of ['/root', '../a', 'a/', 'x\\y', 'A', 'x/./y', 'c:/e'])
    await refused(
      read(
        archive([
          ['a', worker],
          [name, worker],
        ])
      )
    )
  await refused(
    read(
      archive([
        ['a', new Uint8Array(24)],
        ['b', new Uint8Array(9)],
      ])
    )
  )
  await refused(read(archive([['a', new Uint8Array(100000)]], true)))
  const bad = archive([['a', worker]])
  bad[31] ^= 1
  await refused(read(bad))
})

test('duplicate JSON keys, alternate escapes, reserved keys and oversized trees fail closed', () => {
  for (const raw of [
    '{"id":1,"id":2}',
    '{"id":1,"\\u0069d":2}',
    '{"__proto__":{}}',
    '{"constructor":0}',
    '[1e999]',
    '['.repeat(40) + ']'.repeat(40),
    '[1,2,3,4]',
  ])
    expect(readCanonical(utf8(raw), anything, raw === '[1,2,3,4]' ? 3 : 1000)).toBeNull()
})

test('a service review belongs to a particular signed package and source', async () => {
  const seed = new Uint8Array(32).fill(13)
  const key = b64u(publicOf(seed))
  const files = pluginFiles({}, seed)
  const bytes = archive(files)
  const checked = await inspectServices(bytes, { ...inspection, pin: key })
  expect(checked.signer?.key).toBe(key)
  expect(checked.signer?.fingerprint).toHaveLength(16)
  expect(checked.source).toBe('packages.example')
  expect(isInspected(checked)).toBe(true)
  expect(isInspected({ ...checked })).toBe(false)
  expect(Object.isFrozen(checked.required)).toBe(true)
  await refused(inspectServices(bytes, { ...inspection, pin: 'other' }))
  await refused(inspectServices(bytes, { ...inspection, blockedKeys: new Set([key]) }))
  await refused(inspectServices(archive(pluginFiles()), { ...inspection, pin: key }))
  const other = pluginFiles({ name: 'Another' })
  other.push(files[2])
  await refused(inspectServices(archive(other), inspection))
  files[1] = ['worker.js', utf8('other')]
  await refused(inspectServices(archive(files), inspection))
})

test('permission review requires a bounded and consistent service manifest', async () => {
  for (const changes of [
    { id: 'constructor' },
    { min_app: '2.0.0' },
    { hooks: { use: ['unknown'] } },
    { depends: { translate: '=1.0.0' } },
    { exports: { services: ['send', 'send'] } },
    { name: 'Hide\u202eName' },
    { settings: [{ key: 'x' }, { key: 'x' }] },
    ...['page:code', 'net:*.co.uk', 'read:encrypted', 'ui:frame', 'app:frame'].map(p => ({
      permissions: { required: [p], optional: [] },
    })),
  ])
    await refused(samplePlugin(changes))
  await refused(inspectServices(archive([...pluginFiles(), ['assets/a', worker]]), inspection))
})
