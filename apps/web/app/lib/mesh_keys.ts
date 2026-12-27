import { encapsulate } from './crypto/kem'
import { ready } from './crypto/load'
import { isRefused, suiteOf, SUITE } from './crypto/suite'
import { localKeys, openStore } from './e2ee/storage'
import type { MeshPair, MeshPaired } from './mesh_api'
import { deviceAad, sealDevice } from './seal_record'

// Keep the device key with the account's local encryption records. It never
// goes into preferences, the device transfer, a component or the request.
const keyName = (device: string) => 'mesh:' + device
const pairingName = (device: string) => 'mesh-pairing:' + device

export async function prepareMeshKey(
  scope: string,
  device: string,
  instanceKey: Uint8Array,
  signal: AbortSignal
) {
  await ready()
  signal.throwIfAborted()
  const suite = suiteOf(instanceKey)
  if (
    !suite?.constrained ||
    suite.id !== SUITE.h1 ||
    instanceKey.length !== suite.encapsulationKey + 1
  )
    throw new Error('Unsupported mesh pairing key.')
  const exchange = encapsulate(instanceKey)
  if (isRefused(exchange)) throw new Error('Invalid mesh pairing key.')
  try {
    const db = await openStore(scope)
    try {
      const { wrap } = await localKeys(db)
      const name = keyName(device)
      const record = await sealDevice(wrap, 1, deviceAad('mesh', name, scope), exchange.secret)
      signal.throwIfAborted()
      const tx = db.transaction('meta', 'readwrite', { durability: 'strict' })
      // Never replace the key of a live pairing, even from another tab.
      await Promise.all([tx.store.add(record, name), tx.done])
      return exchange.ciphertext
    } finally {
      db.close()
    }
  } finally {
    exchange.secret.fill(0)
  }
}

// A refresh needs the original ciphertext. Keep it together with the wrapped
// day roots, membership and counter floors, sealed for this account and device.
export async function keepMeshPairing(
  scope: string,
  instance: string,
  request: MeshPair,
  response: MeshPaired,
  signal: AbortSignal
) {
  const db = await openStore(scope)
  try {
    const { wrap } = await localKeys(db)
    const name = pairingName(request.device_id)
    const bytes = new TextEncoder().encode(JSON.stringify({ instance, request, response }))
    const record = await sealDevice(wrap, 1, deviceAad('mesh', name, scope), bytes)
    signal.throwIfAborted()
    const tx = db.transaction('meta', 'readwrite', { durability: 'strict' })
    if (!(await tx.store.getKey(keyName(request.device_id))))
      throw new Error('This mesh device was disconnected.')
    await Promise.all([tx.store.put(record, name), tx.done])
  } finally {
    db.close()
  }
}

export async function forgetMeshKey(scope: string, device: string) {
  const db = await openStore(scope)
  try {
    const tx = db.transaction('meta', 'readwrite', { durability: 'strict' })
    await Promise.all([
      tx.store.delete(keyName(device)),
      tx.store.delete(pairingName(device)),
      tx.done,
    ])
  } finally {
    db.close()
  }
}
