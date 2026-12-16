import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { ed25519 } from '@noble/curves/ed25519.js'
import { hybrid } from './fixtures/hybrid_keys'
import { decapsulator, hpkeOpen } from '../crypto/kem'
import { SUITE } from '../crypto/suite'
import { ApiError } from '../api'
import type { BackupOut, Cert, E2eeMe, ItemOut, ReAuthBody } from '../api/gen'
import { derive, phraseMessage } from '../backup_phrase'
import {
  approveByPhrase,
  currentHeader,
  fillGap,
  headerTrusted,
  makeBackup,
  phraseKeys,
  resealBackup,
  restore,
  uploadEpochs,
  type BackupApi,
  type BackupDeps,
} from '../e2ee/backup'
import { RUN_MAX, runsOf, type KeptEpoch } from '../e2ee/backup_keys'
import { wasm } from './helpers/envelope'
import { b64u, hex, unb64u, unhex, utf8 } from '../e2ee/bytes'
import { aekBytes, backupPubsBytes } from '../e2ee/certs'
import { certBytes } from './helpers/certs'
import { engine, type EngineDeps } from '../e2ee/engine'
import type { Mls } from '../e2ee/mls_client'
import { localKeys, openStore, wipe } from '../e2ee/storage'
import { addExports, readExports } from './helpers/e2ee_layout'
import { E2EE_MODULE, type E2eeWasm } from '../e2ee/wasm'
import { built } from './helpers/perms'

const DIR = join(
  fileURLToPath(new URL('.', import.meta.url)),
  '../../../../../crates/e2ee/tests/vectors'
)
const vector = <I, O>(id: string) =>
  JSON.parse(readFileSync(join(DIR, `${id}.json`), 'utf8')) as { id: string; in: I; out: O }
const bytes = (s: string) => {
  const b = unhex(s)
  if (!b) throw new Error('not hex')
  return b
}

const realWasm = async () => {
  const module = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  module.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
  return module
}

describe('vectors', () => {
  test('V7: the phrase key and recovery key from the phrase seed', () => {
    const v = vector<{ seed: string }, Record<string, string>>('v7')
    const seed = bytes(v.in.seed)
    expect(hex(derive(seed, 'e2ee'))).toBe(v.out.e2ee_root)
    const k = phraseKeys(seed)
    expect(hex(k.seed)).toBe(v.out.phrase_seed)
    expect(hex(k.pub)).toBe(v.out.phrase_pub)
    expect(hex(k.recoveryPub)).toBe(v.out.recovery_pub)
  })

  test('V8: the header opens to its plaintext; both signatures over their bytes', async () => {
    const v = vector<
      {
        seed: string
        username: string
        version: number
        identity_seed: string
        identity_seq: number
        header: string
        sealed: string
      },
      Record<string, string>
    >('v8')
    const k = phraseKeys(bytes(v.in.seed))
    const info = wasm.backupHeaderInfo(v.in.username, v.in.version)
    expect(hex(info)).toBe(v.out.info)
    const key = decapsulator(SUITE.h1, k.seed)
    const opened = hpkeOpen(key, info, new Uint8Array(), bytes(v.in.sealed))
    key.free()
    expect(new TextDecoder().decode(opened as Uint8Array)).toBe(v.out.opened)
    expect(v.out.opened).toBe(v.in.header)
    const identity = bytes(v.in.identity_seed)
    const identityPub = hybrid.getPublicKey(identity)
    expect(hex(identityPub)).toBe(v.out.identity_pub)
    const pubs = backupPubsBytes(v.in.username, v.in.version, k.pub)
    expect(hex(pubs)).toBe(v.out.pubs_bytes)
    expect(hex(hybrid.sign(pubs, identity))).toBe(v.out.pubs_sig)
    const vouched = aekBytes(v.in.username, identityPub, v.in.identity_seq)
    expect(hex(vouched)).toBe(v.out.aek_bytes)
    expect(hex(ed25519.sign(vouched, k.recovery))).toBe(v.out.aek_sig)
  })

  test('V9: an item key and a sealed item', async () => {
    const v = vector<
      {
        items_key: string
        username: string
        kind: 'epochs'
        item: string
        version: number
        nonce: string
        plain: string
      },
      Record<string, string>
    >('v9')
    const key = wasm.backupItemKey(
      bytes(v.in.items_key),
      v.in.username,
      v.in.kind,
      v.in.item,
      v.in.version
    )
    expect(hex(key)).toBe(v.out.item_key)
    const sealed = wasm.sealBackupItem(key, utf8(v.in.plain), bytes(v.in.nonce))
    expect(hex(sealed)).toBe(v.out.sealed)
    expect(new TextDecoder().decode(wasm.openBackupItem(key, sealed)!)).toBe(v.in.plain)
    expect(wasm.openBackupItem(new Uint8Array(32), sealed)).toBeUndefined()
  })
})

const kept = (epochs: number[]): KeptEpoch[] =>
  epochs.map(e => ({ epoch: e, content: `s${e}`, start: e * 10, end: e * 10 + 9 }))

test('epochs split into items at each block of 256 and at gaps', () => {
  const runs = runsOf('g', kept([0, 1, 2, 5, 6, ...Array.from({ length: 300 }, (_, i) => i + 7)]))
  expect(runs.map(r => [r.from, r.to])).toEqual([
    [0, 2],
    [5, RUN_MAX - 1],
    [RUN_MAX, 306],
  ])
  expect(runs.every(r => r.epochs.length === r.to - r.from + 1 && r.epochs.length <= RUN_MAX)).toBe(
    true
  )
  expect(runs[1].epochs[0]).toEqual({ s: 's5', start: 50, end: 59 })
  expect(runsOf('g', kept([3, 3, 4])).map(r => [r.from, r.to])).toEqual([[3, 4]])
})

const USER = 'alice'
const SEED = new Uint8Array(64).fill(7)
const OTHER_SEED = new Uint8Array(64).fill(9)
const NOW = 1_800_000_000_000
const GID = 'ab'.repeat(16)

const refused = (status: number, error: string) => new ApiError(error, status, { error })

// One account's key backup on a delivery service, with the checks its routes make.
const server = (recoveryOf: () => Uint8Array) => {
  let identity: { pub: string; seq: number } | null = null
  let version = 0
  let live: BackupOut | null = null
  const items = new Map<string, ItemOut>()
  const nonces = new Set<string>()
  const approved: string[] = []
  const devices = new Map<string, string>()
  const verifyProof = (r: ReAuthBody | undefined | null, purpose: string, context: string) => {
    const p = r?.phrase
    if (!p || !nonces.delete(p.nonce)) throw refused(401, 'Wrong backup phrase')
    const pub = ed25519.getPublicKey(recoveryOf())
    if (!ed25519.verify(unb64u(p.sig)!, phraseMessage(purpose, USER, p.nonce, context), pub))
      throw refused(401, 'Wrong backup phrase')
  }
  const api = (device: () => string | null): BackupApi => ({
    me: async (): Promise<E2eeMe> => ({
      account: identity
        ? {
            identity_pub: identity.pub,
            identity_seq: identity.seq,
            approved_only: false,
            account_sig: '',
            account_at: 0,
          }
        : null,
      device: device()
        ? { id: device()!, state: 'pending', keypackages: 1, last_resort_at: 0 }
        : null,
      backup: version ? { version, updated_at: 0, bytes: 0 } : null,
    }),
    get: async () => live,
    put: async body => {
      if (body.version !== version + 1) throw refused(409, 'Backup changed. Try again.')
      if (!identity) throw refused(400, 'Set an encryption key first')
      const phrase = unb64u(body.phrase_pub)!
      if (
        !hybrid.verify(
          unb64u(body.pubs_sig)!,
          backupPubsBytes(USER, body.version, phrase),
          unb64u(identity.pub)!
        )
      )
        throw refused(400, "That signature doesn't verify")
      const vouched = aekBytes(USER, unb64u(identity.pub)!, identity.seq)
      if (!ed25519.verify(unb64u(body.aek_sig)!, vouched, ed25519.getPublicKey(recoveryOf())))
        throw refused(400, "That signature doesn't verify")
      if (live?.phrase_pub !== body.phrase_pub)
        verifyProof(body.reauth, 'set_e2ee_backup', body.phrase_pub)
      version = body.version
      live = { ...body, bytes: 0, updated_at: 0 } as BackupOut
      return live
    },
    items: async cursor => {
      const all = [...items.values()].sort((a, b) =>
        `${a.kind}/${a.item}`.localeCompare(`${b.kind}/${b.item}`)
      )
      const from = cursor ? Number(cursor) : 0
      const page = all.slice(from, from + 2)
      return { items: page, next: from + 2 < all.length ? String(from + 2) : null }
    },
    putItems: async list => {
      if (!live) throw refused(404, 'Not found')
      for (const it of list) {
        if (it.version !== live.version) throw refused(400, 'Backup changed. Try again.')
        items.set(`${it.kind}/${it.item}`, { ...it, updated_at: 0 })
      }
      return { bytes: 0 }
    },
    challenge: async () => {
      const nonce = b64u(crypto.getRandomValues(new Uint8Array(16)))
      nonces.add(nonce)
      return { nonce, username: USER, expires_at: 0 }
    },
    approve: async (id: string, body: { cert: Cert; reauth: ReAuthBody }) => {
      verifyProof(body.reauth, 'approve_device', `${id}:${devices.get(id)}`)
      approved.push(id)
      return {} as never
    },
  })
  return {
    api,
    approved,
    items,
    setIdentity: (pub: string, seq: number) => (identity = { pub, seq }),
    register: (id: string, signaturePub: string) => devices.set(id, signaturePub),
    dropHeader: () => (live = null),
    swap: (b: Partial<BackupOut>) => (live = { ...live!, ...b }),
  }
}

let scopes = 0
const device = async () => {
  const scope = `backup_${(scopes += 1)}`
  const deps: EngineDeps = { wasm: realWasm, open: openStore, wipe }
  const e = engine(deps)
  await e.start(scope, true)
  const dev = await e.newDevice(USER, false)
  return { e, mls: e as unknown as Mls, scope, dev }
}

// An approved device holding a new account key, with three epochs of a group kept.
const first = async (srv: ReturnType<typeof server>) => {
  const d = await device()
  const made = await d.e.newIdentity(USER, NOW / 1000)
  await d.e.certifySelf(NOW / 1000, 1)
  await d.e.keepIdentity(1)
  srv.setIdentity(made.identity_pub, 1)
  const db = await openStore(d.scope)
  const keys = await localKeys(db)
  await addExports(
    db,
    keys.wrap,
    GID,
    [0, 1, 2].map(epoch => ({
      epoch,
      content: new Uint8Array(32).fill(epoch + 1),
      ephemeral: new Uint8Array(32),
      call: new Uint8Array(32),
      start: epoch * 100,
      end: epoch < 2 ? epoch * 100 + 99 : null,
    }))
  )
  db.close()
  return d
}

const depsOf = (srv: ReturnType<typeof server>, mls: Mls, id: () => string | null): BackupDeps => ({
  ds: srv.api(id),
  mls,
  username: USER,
  now: () => NOW,
  wait: async () => {},
})

const contentOf = async (scope: string, gid: string) => {
  const db = await openStore(scope)
  const keys = await localKeys(db)
  const out = (await readExports(db, keys.wrap, gid)).map(e => [e.epoch, e.content[0]])
  db.close()
  return out
}

describe('key backup', () => {
  test('a new device approved by phrase gets the key and restores history', async () => {
    const srv = server(() => derive(SEED, 'account'))
    const a = await first(srv)
    await makeBackup(
      depsOf(srv, a.mls, () => a.dev.id),
      SEED
    )
    expect(await a.e.backup()).toEqual({
      version: 1,
      phrasePub: b64u(phraseKeys(SEED).pub),
      itemsVersion: 1,
    })
    expect(await uploadEpochs(depsOf(srv, a.mls, () => a.dev.id))).toBe('done')
    expect([...srv.items.keys()]).toEqual([`epochs/${GID}:0`, 'trust/trust'])
    expect((await a.e.backupItems(USER))?.items).toEqual([])

    const b = await device()
    srv.register(b.dev.id, b.dev.signaturePub)
    const deps = depsOf(srv, b.mls, () => b.dev.id)
    expect(await approveByPhrase(deps, OTHER_SEED)).toBe('mismatch')
    expect(await b.e.identity()).toBeNull()
    expect(await approveByPhrase(deps, SEED)).toBe('approved')
    expect(srv.approved).toEqual([b.dev.id])
    expect(await b.e.identity()).toEqual(await a.e.identity())
    const steps = []
    for await (const p of restore(deps)) steps.push([p.done, p.total])
    expect(steps).toEqual([
      [1, 2],
      [2, 2],
    ])
    expect(await contentOf(b.scope, GID)).toEqual([
      [0, 1],
      [1, 2],
      [2, 3],
    ])
  })

  test('the cert the phrase approval makes verifies under the account key', async () => {
    const srv = server(() => derive(SEED, 'account'))
    const a = await first(srv)
    await makeBackup(
      depsOf(srv, a.mls, () => a.dev.id),
      SEED
    )
    const b = await device()
    srv.register(b.dev.id, b.dev.signaturePub)
    let cert: Cert | null = null
    const deps = depsOf(srv, b.mls, () => b.dev.id)
    const approve = deps.ds.approve
    deps.ds.approve = async (id, body) => {
      cert = body.cert
      return approve(id, body)
    }
    expect(await approveByPhrase(deps, SEED)).toBe('approved')
    const c = cert as unknown as Cert
    const aek = unb64u((await a.e.identity())!.pub)!
    const msg = certBytes(
      'd',
      USER,
      b.dev.id,
      unb64u(b.dev.signaturePub)!,
      unb64u(b.dev.historyPub)!,
      c.issued_at,
      1
    )
    expect(hybrid.verify(unb64u(c.sig)!, msg, aek)).toBe(true)
  })

  test('restore refuses a wrong aek_sig, another account key and a rolled-back version', () => {
    const k = phraseKeys(SEED)
    const identity = hybrid.keygen().secretKey
    const identityPub = b64u(hybrid.getPublicKey(identity))
    const header = (version: number, recovery = k.recovery, key = identity) => ({
      version,
      phrase_pub: b64u(k.pub),
      pubs_sig: b64u(hybrid.sign(backupPubsBytes(USER, version, k.pub), key)),
      aek_sig: b64u(ed25519.sign(aekBytes(USER, hybrid.getPublicKey(identity), 3), recovery)),
    })
    const o = { username: USER, keys: k, identityPub, identitySeq: 3, marks: null }
    expect(headerTrusted(header(4), o)).toBe(true)
    expect(headerTrusted(header(4, derive(OTHER_SEED, 'account')), o)).toBe(false)
    expect(headerTrusted(header(4, k.recovery, hybrid.keygen().secretKey), o)).toBe(false)
    expect(headerTrusted(header(4), { ...o, identitySeq: 2 })).toBe(false)
    expect(headerTrusted(header(4), { ...o, marks: { backupVersion: 5 } })).toBe(false)
    expect(headerTrusted(header(4), { ...o, marks: { identitySeq: 4 } })).toBe(false)
    expect(headerTrusted(header(4), { ...o, keys: phraseKeys(OTHER_SEED) })).toBe(false)
  })

  test('a header whose account key is not the one the server lists is refused', async () => {
    const srv = server(() => derive(SEED, 'account'))
    const a = await first(srv)
    await makeBackup(
      depsOf(srv, a.mls, () => a.dev.id),
      SEED
    )
    const other = hybrid.keygen().secretKey
    const otherPub = hybrid.getPublicKey(other)
    srv.setIdentity(b64u(otherPub), 1)
    srv.swap({
      pubs_sig: b64u(hybrid.sign(backupPubsBytes(USER, 1, phraseKeys(SEED).pub), other)),
      aek_sig: b64u(ed25519.sign(aekBytes(USER, otherPub, 1), derive(SEED, 'account'))),
    })
    const b = await device()
    srv.register(b.dev.id, b.dev.signaturePub)
    expect(
      await approveByPhrase(
        depsOf(srv, b.mls, () => b.dev.id),
        SEED
      )
    ).toBe('mismatch')
    expect(await b.e.identity()).toBeNull()
    expect(srv.approved).toEqual([])
  })

  test('a confirmation refused for pace is sent again after the pause', async () => {
    const srv = server(() => derive(SEED, 'account'))
    const a = await first(srv)
    const deps = depsOf(srv, a.mls, () => a.dev.id)
    const put = deps.ds.put
    let refusals = 1
    deps.ds.put = async body => {
      if (refusals-- > 0) throw refused(429, 'Wait 3 seconds between attempts')
      return put(body)
    }
    const waits: number[] = []
    await makeBackup({ ...deps, wait: async ms => void waits.push(ms) }, SEED)
    expect(waits).toEqual([3500])
    expect((await deps.ds.get())?.version).toBe(1)
  })

  test('without a backup the phrase approves nothing', async () => {
    const srv = server(() => derive(SEED, 'account'))
    await first(srv)
    const b = await device()
    expect(
      await approveByPhrase(
        depsOf(srv, b.mls, () => b.dev.id),
        SEED
      )
    ).toBe('no_backup')
  })

  test('items written after a reset do not open with the earlier header', async () => {
    let recovery = derive(SEED, 'account')
    const srv = server(() => recovery)
    const a = await first(srv)
    const deps = depsOf(srv, a.mls, () => a.dev.id)
    await makeBackup(deps, SEED)
    const before = (await deps.ds.get())!
    recovery = derive(OTHER_SEED, 'account')
    await makeBackup(deps, OTHER_SEED)
    expect((await a.e.backup())?.version).toBe(2)
    expect(await uploadEpochs(deps)).toBe('done')
    expect([...srv.items.values()].every(i => i.version === 2)).toBe(true)

    const b = await device()
    const old = await b.e.openHeader(USER, 1, b64u(phraseKeys(SEED).seed), before.header)
    expect(old).not.toBeNull()
    await b.e.keepIdentity(1)
    await b.e.keepBackup(1, before.phrase_pub)
    const got = await b.e.restoreItems(USER, [...srv.items.values()])
    expect(got).toEqual({ epochs: 0, failed: 2 })
  })

  test('revoking an approved device seals the header again under a new items key', async () => {
    const srv = server(() => derive(SEED, 'account'))
    const a = await first(srv)
    const deps = depsOf(srv, a.mls, () => a.dev.id)
    await makeBackup(deps, SEED)
    const pub = (await a.e.identity())!.pub
    expect(await resealBackup(deps, { identityPub: pub })).toBe('resealed')
    const live = (await deps.ds.get())!
    expect(live.version).toBe(2)
    expect(live.phrase_pub).toBe(b64u(phraseKeys(SEED).pub))
    expect((await a.e.backup())?.itemsVersion).toBe(2)
    srv.swap({ phrase_pub: b64u(phraseKeys(OTHER_SEED).pub) })
    expect(await resealBackup(deps, { identityPub: pub })).toBe('mismatch')
    srv.dropHeader()
    expect(await resealBackup(deps, { identityPub: pub })).toBe('none')
  })

  test('a header sealed to a bare phrase key reads as no backup; the next backup replaces it', async () => {
    const srv = server(() => derive(SEED, 'account'))
    const a = await first(srv)
    const deps = depsOf(srv, a.mls, () => a.dev.id)
    await makeBackup(deps, SEED)
    srv.swap({ phrase_pub: b64u(new Uint8Array(32).fill(4)) })
    expect(currentHeader((await deps.ds.get())!)).toBe(false)
    const pub = (await a.e.identity())!.pub
    expect(await resealBackup(deps, { identityPub: pub })).toBe('none')
    const b = await device()
    srv.register(b.dev.id, b.dev.signaturePub)
    expect(
      await approveByPhrase(
        depsOf(srv, b.mls, () => b.dev.id),
        SEED
      )
    ).toBe('no_backup')
    await makeBackup(deps, SEED)
    const live = (await deps.ds.get())!
    expect(currentHeader(live)).toBe(true)
    expect(live.phrase_pub).toBe(b64u(phraseKeys(SEED).pub))
  })

  test('a gap fills only from the group that has it', async () => {
    const srv = server(() => derive(SEED, 'account'))
    const a = await first(srv)
    const deps = depsOf(srv, a.mls, () => a.dev.id)
    await makeBackup(deps, SEED)
    await uploadEpochs(deps)
    const b = await device()
    srv.register(b.dev.id, b.dev.signaturePub)
    const bd = depsOf(srv, b.mls, () => b.dev.id)
    expect(await approveByPhrase(bd, SEED)).toBe('approved')
    expect(await fillGap(bd, 'cd'.repeat(16))).toBe(0)
    expect(await fillGap(bd, GID)).toBe(3)
    expect(await fillGap(bd, GID)).toBe(0)
  })

  test('the approval bundle carries the items keys, or the epochs without a backup', async () => {
    const srv = server(() => derive(SEED, 'account'))
    const a = await first(srv)
    const b = await device()
    const ask = await b.e.ask()
    const scanned = {
      deviceId: b.dev.id,
      signaturePub: b.dev.signaturePub,
      historyPub: b.dev.historyPub,
      code: ask.code,
    }
    const id = (await a.e.identity())!
    const plain = await a.e.sealApproval(scanned, NOW / 1000)
    expect(await b.e.openApproval(plain.secrets, id.pub, id.seq)).toBe('installed')
    expect(await b.e.backup()).toBeNull()
    expect(await contentOf(b.scope, GID)).toEqual([
      [0, 1],
      [1, 2],
      [2, 3],
    ])

    await makeBackup(
      depsOf(srv, a.mls, () => a.dev.id),
      SEED
    )
    const c = await device()
    const ask2 = await c.e.ask()
    const sealed = await a.e.sealApproval(
      {
        ...scanned,
        deviceId: c.dev.id,
        signaturePub: c.dev.signaturePub,
        historyPub: c.dev.historyPub,
        ...ask2,
      },
      NOW / 1000
    )
    expect(await c.e.openApproval(sealed.secrets, id.pub, id.seq)).toBe('installed')
    expect(await c.e.backup()).toEqual({
      version: 1,
      phrasePub: b64u(phraseKeys(SEED).pub),
      itemsVersion: 1,
    })
    expect(await contentOf(c.scope, GID)).toEqual([])
  })
})
