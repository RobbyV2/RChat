// What a browser's encryption storage holds, written by the device engine of this build under
// local keys whose bytes are known: an approved device with its account key, an approval
// request, a backup, marks, epochs and trust records; a shared computer's device; and the
// approval bundle the device seals for a pending one. Nonces and sealed keys are fresh on every
// run, so the file is made once and kept; every build must read it.
import 'fake-indexeddb/auto'
import { b64u, hex } from '../../app/lib/e2ee/bytes'
import { encodeRChatGroup } from '../../app/lib/e2ee/certs'
import { engine, type EngineDeps } from '../../app/lib/e2ee/engine'
import { kemPubOf } from '../../app/lib/e2ee/profile'
import { openStore, wipe, type LocalKeys } from '../../app/lib/e2ee/storage'
import {
  addExports,
  sealBackup,
  writeBackup,
  writeMarks,
  writeTrust,
  writeUploaded,
} from '../../app/lib/__tests__/helpers/e2ee_layout'
import { observe, verify, type TrustRecord } from '../../app/lib/e2ee/trust'
import { pub, seed } from './device'

export const WRAP = 0x31
export const HMAC = 0x32
export const SHARE = 0x33
export const HISTORY_SEED = 41
const GID = 'ab'.repeat(16)
export const GROUP = 'cd'.repeat(16)

const fill = (n: number, len = 32) => new Uint8Array(len).fill(n)

const keysOf = async (): Promise<LocalKeys> => ({
  wrap: await crypto.subtle.importKey('raw', fill(WRAP), { name: 'AES-GCM' }, false, [
    'encrypt',
    'decrypt',
  ]),
  hmac: await crypto.subtle.importKey('raw', fill(HMAC), { name: 'HMAC', hash: 'SHA-256' }, false, [
    'sign',
  ]),
})

// A stored value as JSON: bytes as {"$bytes"}.
const stored = (x: unknown): unknown => {
  if (x instanceof Uint8Array) return { $bytes: b64u(x) }
  if (Array.isArray(x)) return x.map(stored)
  if (x && typeof x === 'object')
    return Object.fromEntries(Object.entries(x).map(([k, v]) => [k, stored(v)]))
  return x
}

const dump = async (scope: string) => {
  const db = await openStore(scope)
  const out: Record<string, { key: unknown; value: unknown }[]> = {}
  for (const name of db.objectStoreNames) {
    const t = db.transaction(name, 'readonly')
    const keys = await t.store.getAllKeys()
    const values = await t.store.getAll()
    out[name] = keys
      .map((key, i) => ({ key, value: stored(values[i]) }))
      .filter(({ key }) => !(name === 'meta' && key === 'keys'))
  }
  db.close()
  return out
}

let scopes = 0

export const keptVectors = async (wasm: EngineDeps['wasm']) => {
  const deps: EngineDeps = { wasm, open: openStore, wipe, keys: keysOf }
  const scope = `e2ee_vectors_${(scopes += 1)}`
  const e = engine(deps)
  await e.start(scope, true)
  const device = await e.newDevice('alice', false)
  await e.keyPackages(2, false, 1_800_000_000, 56)
  const made = await e.newIdentity('alice', 1_800_000_000)
  await e.keepIdentity(1)
  const ask = await e.ask()
  // A group this device made and another device joined, merged at 200 as handshake 7.
  const ext = hex(
    encodeRChatGroup({
      instance: 'chat.example.com',
      audience: 1,
      spaceId: 'ef'.repeat(16),
      generation: 1,
      compliance: false,
      public: false,
      complianceKey: '',
    })
  )
  const group = await e.create(GROUP, ext, pub(3))
  await e.keep(GROUP, 100, 0)
  const other = engine(deps)
  await other.start(`e2ee_vectors_${(scopes += 1)}`, true)
  await other.newDevice('bob', false)
  const join = await other.externalJoin(GROUP, group.groupInfo, group.tree)
  await e.stage(GROUP, join.commit)
  await e.noteSeen(GROUP, 0, 12)
  await e.merge(GROUP, 200, 7)
  await other.forget()
  const db = await openStore(scope)
  const { wrap } = await keysOf()
  await addExports(db, wrap, GID, [
    {
      epoch: 3,
      content: fill(9),
      ephemeral: new Uint8Array(),
      call: new Uint8Array(),
      start: 10,
      end: 20,
    },
    {
      epoch: 4,
      content: fill(10),
      ephemeral: new Uint8Array(),
      call: new Uint8Array(),
      start: 20,
      end: null,
    },
  ])
  const bob = verify(
    observe(
      'bob',
      undefined,
      { aek: pub(2), identity_seq: 1, account_at: 5, approved_only: false },
      7
    ).next,
    pub(2),
    8
  )
  const trusted: TrustRecord = { ...bob, acked_devices: ['cd'.repeat(16)] }
  await writeTrust(db, [trusted])
  await writeMarks(db, { v: 1, identitySeq: 1, accountAt: 5 })
  await writeUploaded(db, { v: 1, groups: { [GID]: { sent: 3, ended: 3 } }, trust: 'h' })
  db.close()
  // The bundle for a pending device, sealed before the backup exists so it carries the epochs.
  const pending = {
    deviceId: 'cd'.repeat(16),
    signaturePub: pub(40),
    historyPub: b64u(kemPubOf(seed(HISTORY_SEED))),
    code: b64u(fill(42, 16)),
  }
  const bundle = await e.sealApproval(pending, 1_800_000_100)
  const db2 = await openStore(scope)
  await writeBackup(
    db2,
    await sealBackup(wrap, device.id, 3, pub(43), [{ version: 3, key: fill(44) }])
  )
  db2.close()
  const records = await dump(scope)
  await e.close()

  const sharedScope = `e2ee_vectors_${(scopes += 1)}`
  const s = engine(deps)
  await s.start(sharedScope, true)
  const sharedDevice = await s.newDevice('alice', true, b64u(fill(SHARE)))
  const sharedRecords = await dump(sharedScope)
  await s.close()
  await wipe(scope)
  await wipe(sharedScope)

  return {
    v: 1,
    wrap: b64u(fill(WRAP)),
    hmac: b64u(fill(HMAC)),
    own: {
      device,
      identity_pub: made.identity_pub,
      ask,
      records,
    },
    shared: {
      share: b64u(fill(SHARE)),
      device: sharedDevice,
      records: sharedRecords,
    },
    bundle: {
      username: 'alice',
      pending,
      history_seed: b64u(seed(HISTORY_SEED)),
      cert: bundle.cert,
      secrets: bundle.secrets,
    },
  }
}
