import { afterEach, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { hybrid } from './fixtures/hybrid_keys'
import { hex, utf8 } from '../e2ee/bytes'
import { encodeRChatGroup } from './helpers/certs'
import { E2EE_MODULE, NO_E2EE, e2eeModule, loadE2ee, unloadE2ee, type E2eeWasm } from '../e2ee/wasm'
import { built } from './helpers/perms'

afterEach(unloadE2ee)

test('the encryption module loads lazily, once', async () => {
  let calls = 0
  const load = async () => {
    calls++
    return {} as E2eeWasm
  }
  expect(calls).toBe(0)
  const [a, b] = await Promise.all([loadE2ee(load), loadE2ee(load)])
  expect(calls).toBe(1)
  expect(a).toBe(b)
  expect(await loadE2ee(load)).toBe(a)
  expect(calls).toBe(1)
})

test('a failed load is tried again', async () => {
  const failed = await loadE2ee(() => Promise.reject(new Error('offline'))).then(
    () => null,
    (e: unknown) => e
  )
  expect(failed instanceof Error).toBe(true)
  let calls = 0
  await loadE2ee(async () => {
    calls++
    return {} as E2eeWasm
  })
  expect(calls).toBe(1)
})

test('a device without WebAssembly has no encryption', async () => {
  const refused = await e2eeModule('/wasm', () => false)().then(
    () => null,
    (e: unknown) => e
  )
  expect(refused).toEqual(new Error(NO_E2EE))
})

const started = () =>
  loadE2ee(async () => {
    const module = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
      initSync: (init: { module: Uint8Array }) => unknown
    }
    module.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
    return module
  })

test('the built module names its version', async () => {
  const module = await started()
  expect(/^\d+\.\d+\.\d+$/.test(module.e2ee_version())).toBe(true)
})

test('a device signs with its leaf key, makes KeyPackages and keeps a group as a blob', async () => {
  const { MlsDevice } = await started()
  const id = '0a'.repeat(16)
  const device = new MlsDevice('alice', id)
  const message = utf8('rchat test v1')
  expect(hybrid.verify(device.sign(message), message, device.signaturePub())).toBe(true)
  expect(() => new MlsDevice('Alice', id)).toThrow('Invalid credential identity')
  expect(() => new MlsDevice('alice', 'short')).toThrow('Invalid credential identity')

  const now = Math.floor(Date.now() / 1000)
  const first = device.keyPackage(false, now, 56)
  expect(first.length).toBeGreaterThan(300)
  expect(hex(device.keyPackage(false, now, 56))).not.toBe(hex(first))
  expect(() => device.keyPackage(false, now, 84)).toThrow('KeyPackage lifetime out of range')

  const gid = new Uint8Array(16).fill(7)
  const ext = encodeRChatGroup({
    instance: 'chat.example',
    audience: 1,
    spaceId: '09'.repeat(16),
    generation: 3,
    compliance: false,
    public: false,
    complianceKey: '',
  })
  const bare = new Uint8Array(32).fill(5)
  expect(() => device.createGroup(gid, ext, bare)).toThrow('Invalid group binding')
  const dsPub = hybrid.getPublicKey(bare)
  const made = device.createGroup(gid, ext, dsPub)
  expect(made.groupInfo.length).toBeGreaterThan(200)
  expect(made.tree.length).toBeGreaterThan(100)
  expect(() => device.createGroup(gid, ext, dsPub)).toThrow('Invalid group binding')
  expect(device.epoch(gid)).toBe(0)
  expect(device.ownLeaf(gid)).toBe(0)
  expect(JSON.parse(device.binding(gid))).toEqual({ ext: hex(ext), external_senders: [hex(dsPub)] })
  expect(JSON.parse(device.members(gid))).toEqual([
    {
      index: 0,
      kind: 'd',
      username: 'alice',
      device_id: id,
      signature_pub: hex(device.signaturePub()),
    },
  ])
  const exports = JSON.parse(device.exports(gid)) as Record<string, string | number>
  expect(exports.epoch).toBe(0)
  expect(new Set([exports.content, exports.ephemeral, exports.call]).size).toBe(3)

  const again = new MlsDevice('alice', id, device.signerSecret())
  expect(hex(again.signaturePub())).toBe(hex(device.signaturePub()))
  expect(hex(again.importGroup(device.exportGroup(gid)))).toBe(hex(gid))
  expect(again.exports(gid)).toBe(device.exports(gid))
  expect(() => again.importGroup(new Uint8Array([9]))).toThrow('Invalid stored state')

  const update = again.selfUpdate(gid, '[]')
  expect((JSON.parse(update.staged) as { epoch: number; path: boolean }).path).toBe(true)
  again.discard(gid)
  expect(again.epoch(gid)).toBe(0)
  again.selfUpdate(gid, '[]')
  expect((JSON.parse(again.confirm(gid)) as { epoch: number }).epoch).toBe(1)
  expect(again.exports(gid)).not.toBe(device.exports(gid))

  again.forget(gid)
  expect(again.epoch(gid)).toBeUndefined()
  expect(() => again.exports(gid)).toThrow('Unknown group')
  expect(() => again.exports(new Uint8Array(3))).toThrow('Unknown group')
})
