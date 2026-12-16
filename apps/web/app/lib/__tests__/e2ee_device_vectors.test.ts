import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { MADE, assetPath, vectorText } from '../../../scripts/e2ee_vectors/files'
import { decapsulator, hpkeOpen } from '../crypto/kem'
import { isRefused } from '../crypto/suite'
import type { Device } from '../api/gen'
import { b64u, unb64u } from '../e2ee/bytes'
import { unapprovedAlarms, type Alarm } from '../e2ee/devices'
import { engine } from '../e2ee/engine'
import { KEY_SUITE, signaturePubOf } from '../e2ee/profile'
import { openStore, wipe, type LocalKeys } from '../e2ee/storage'
import { readExports, readGroup, readWindows } from './helpers/e2ee_layout'
import { e2eeWasm } from './helpers/e2ee'

const read = (file: string) => readFileSync(assetPath(file), 'utf8')

describe('assets/e2ee', () => {
  for (const [file, make] of Object.entries(MADE))
    test(`${file}.json is what this build makes`, async () => {
      expect(read(file) === (await vectorText(file, await make()))).toBe(true)
    })

  test("the alarms of unapproved devices are the device core's", () => {
    const { unapproved } = JSON.parse(read('device')) as {
      unapproved: { own: Device[]; leaves: string[]; alarms: Alarm[] }
    }
    const leaves = unapproved.leaves.map(device => ({ device }))
    expect(unapprovedAlarms(leaves, unapproved.own)).toEqual(unapproved.alarms)
  })

  type Stored = { key: IDBValidKey; value: unknown }
  interface Kept {
    wrap: string
    hmac: string
    own: {
      device: { id: string; signaturePub: string }
      identity_pub: string
      ask: { code: string }
      records: Record<string, Stored[]>
    }
    shared: { share: string; device: { id: string }; records: Record<string, Stored[]> }
    bundle: {
      username: string
      pending: { deviceId: string; signaturePub: string; code: string }
      history_seed: string
      secrets: string
    }
  }
  const kept = JSON.parse(read('kept')) as Kept

  const decode = (x: unknown): unknown => {
    if (Array.isArray(x)) return x.map(decode)
    if (x && typeof x === 'object') {
      const o = x as Record<string, unknown>
      if (typeof o.$bytes === 'string' && Object.keys(o).length === 1) return unb64u(o.$bytes)
      return Object.fromEntries(Object.entries(o).map(([k, v]) => [k, decode(v)]))
    }
    return x
  }

  let scopes = 0
  const restore = async (records: Record<string, Stored[]>) => {
    const scope = `kept_vectors_${(scopes += 1)}`
    const db = await openStore(scope)
    for (const [name, rows] of Object.entries(records))
      for (const { key, value } of rows) {
        const store = db.transaction(name, 'readwrite').store
        await (store.keyPath === null ? store.put(decode(value), key) : store.put(decode(value)))
      }
    db.close()
    return scope
  }
  const keys = async (): Promise<LocalKeys> => ({
    wrap: await crypto.subtle.importKey(
      'raw',
      unb64u(kept.wrap)!.slice().buffer,
      'AES-GCM',
      false,
      ['encrypt', 'decrypt']
    ),
    hmac: await crypto.subtle.importKey(
      'raw',
      unb64u(kept.hmac)!.slice().buffer,
      { name: 'HMAC', hash: 'SHA-256' },
      false,
      ['sign']
    ),
  })
  const opened = async (records: Record<string, Stored[]>) => {
    const scope = await restore(records)
    const e = engine({ wasm: e2eeWasm, open: openStore, wipe, keys })
    await e.start(scope, true)
    return { e, scope }
  }

  test('the kept storage opens as it was written', async () => {
    const { e, scope } = await opened(kept.own.records)
    expect((await e.device())?.id).toBe(kept.own.device.id)
    expect((await e.identity())?.pub).toBe(kept.own.identity_pub)
    expect(await e.ask()).toEqual(kept.own.ask)
    expect((await e.trust()).map(r => r.username)).toEqual(['bob'])
    expect((await e.backup())?.version).toBe(3)
    const db = await openStore(scope)
    const { wrap } = await keys()
    expect((await readExports(db, wrap, 'ab'.repeat(16))).map(x => x.epoch)).toEqual([3, 4])
    const group = await readGroup(db, wrap, 'cd'.repeat(16))
    expect(group?.exports.map(x => [x.epoch, x.start, x.end])).toEqual([
      [0, 100, 200],
      [1, 200, null],
    ])
    expect(group?.seen).toEqual([{ epoch: 0, highestId: 12, end: 200 }])
    expect((await readWindows(db, wrap, 'cd'.repeat(16))).length).toBeGreaterThan(0)
    db.close()
    expect((await e.members('cd'.repeat(16))).length).toBe(2)
    await e.forget()
  })

  test("the kept shared computer's device opens with its share", async () => {
    const { e } = await opened(kept.shared.records)
    expect((await e.device())?.id).toBe(kept.shared.device.id)
    await expect(e.ask()).rejects.toThrow('session')
    expect(await e.unlock(kept.shared.share)).toBe(true)
    expect((await e.ask()).code.length).toBe(22)
    await e.forget()
  })

  test('the kept approval bundle opens with the pending device history key', async () => {
    const { username, pending, history_seed, secrets } = kept.bundle
    const wasm = await e2eeWasm()
    const info = wasm.approveInfo(username, pending.deviceId, unb64u(pending.signaturePub)!)
    const key = decapsulator(KEY_SUITE, unb64u(history_seed)!)
    const plain = hpkeOpen(key, info, new Uint8Array(), unb64u(secrets)!)
    key.free()
    expect(isRefused(plain)).toBe(false)
    const bundle = JSON.parse(new TextDecoder().decode(plain as Uint8Array)) as {
      code: string
      identity_sk: string
      history: { group: string; from: number; to: number }[]
    }
    expect(bundle.code).toBe(pending.code)
    expect(b64u(signaturePubOf(unb64u(bundle.identity_sk)!))).toBe(kept.own.identity_pub)
    expect(bundle.history.map(h => [h.group, h.from, h.to])).toEqual([
      ['cd'.repeat(16), 0, 1],
      ['ab'.repeat(16), 3, 4],
    ])
  })
})
