import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import { ephemeral } from '../crypto/kem'
import { SUITE } from '../crypto/suite'
import { localKeys, openStore, wipe } from '../e2ee/storage'
import { forgetMeshKey, keepMeshPairing, prepareMeshKey } from '../mesh_keys'
import { b64u } from '../e2ee/bytes'
import { deviceAad, openDevice } from '../seal_record'
import { own } from './helpers/fixture'

test('only the KEM ciphertext leaves the local vault, and a second tab cannot overwrite the key', async () => {
  const scope = own('https://mesh.test|alice', wipe)
  const instance = own(ephemeral(SUITE.h1), key => key.free())
  const publicKey = instance.publicKey()
  const { signal } = new AbortController()
  const ciphertext = await prepareMeshKey(scope, 'device', publicKey, signal)
  const secret = instance.decapsulate(ciphertext)
  expect(ciphertext[0]).toBe(SUITE.h1)
  expect(ciphertext.length).toBe(1121)
  const db = own(await openStore(scope), db => db.close())
  const { wrap } = await localKeys(db)
  const record = await db.get('meta', 'mesh:device')
  expect(record).not.toEqual(secret)
  const open = (owner: string, id: string) =>
    openDevice(wrap, deviceAad('mesh', 'mesh:' + id, owner), record)
  expect(await open(scope, 'device')).toEqual(secret)
  expect(await open('https://other.test|alice', 'device')).toBeNull()
  expect(await open('https://mesh.test|bob', 'device')).toBeNull()
  expect(await open(scope, 'other')).toBeNull()
  await expect(prepareMeshKey(scope, 'device', publicKey, signal)).rejects.toThrow()
  expect(await db.get('meta', 'mesh:device')).toEqual(record)
  const request = {
    device_id: 'device',
    node_num: 42,
    ciphertext: b64u(ciphertext),
    scopes: ['c12'],
  }
  const response = { id: 3, scopes: [] }
  await keepMeshPairing(scope, 'local', request, response, signal)
  const saved = await db.get('meta', 'mesh-pairing:device')
  const opened = await openDevice(wrap, deviceAad('mesh', 'mesh-pairing:device', scope), saved)
  expect(new TextDecoder().decode(opened?.slice())).toBe(
    JSON.stringify({ instance: 'local', request, response })
  )
  await forgetMeshKey(scope, 'device')
  expect(await db.get('meta', 'mesh:device')).toBeUndefined()
  expect(await db.get('meta', 'mesh-pairing:device')).toBeUndefined()
  await expect(keepMeshPairing(scope, 'local', request, response, signal)).rejects.toThrow(
    'disconnected'
  )
})

test('unsupported suites, malformed public keys and ended sessions cannot pair', async () => {
  const key = own(ephemeral(SUITE.h1), key => key.free()).publicKey()
  const scope = 'https://mesh.test|cancelled'
  const controller = new AbortController()
  const pair = (bytes: Uint8Array) => prepareMeshKey(scope, 'device', bytes, controller.signal)
  await expect(pair(Uint8Array.of(SUITE.c1, ...key.slice(1)))).rejects.toThrow('Unsupported')
  await expect(pair(key.slice(1))).rejects.toThrow('Unsupported')
  controller.abort()
  await expect(pair(key)).rejects.toThrow()
})
