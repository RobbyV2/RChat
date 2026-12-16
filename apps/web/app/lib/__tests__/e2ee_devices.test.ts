import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { hybrid } from './fixtures/hybrid_keys'
import { ApiError } from '../api'
import type { Device, Directory, E2eeMe, ReAuthBody, RotationRecord } from '../api/gen'
import { b64u, unb64u } from '../e2ee/bytes'
import { rotateBytes } from '../e2ee/certs'
import {
  makeNewKey,
  revokeOther,
  rotateNowShown,
  approveByQr,
  approveQr,
  keysHash,
  certified,
  ownKeyAlarm,
  parseApproveQr,
  receiveApproval,
  setUp,
  unapprovedAlarms,
  type DevicesApi,
  type DevicesDeps,
} from '../e2ee/devices'
import { engine, type EngineDeps } from '../e2ee/engine'
import type { Mls } from '../e2ee/mls_client'
import { localKeys, openStore, wipe } from '../e2ee/storage'
import { addExports, readExports, sealDevice, writeDevice } from './helpers/e2ee_layout'
import { E2EE_MODULE, type E2eeWasm } from '../e2ee/wasm'
import { alarms, E2EE_EMPTY } from '../slices/e2ee'
import type { RChatState } from '../store_types'
import { built } from './helpers/perms'

const realWasm = async () => {
  const module = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  module.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
  return module
}

const refused = (status: number, error: string) => new ApiError(error, status, { error })

let scopes = 0
const realEngine = async () => {
  const deps: EngineDeps = { wasm: realWasm, open: openStore, wipe }
  const e = engine(deps)
  await e.start(`devices_${(scopes += 1)}`, true)
  return e as unknown as Mls
}

const NOW = 1_800_000_000_000

// One account's encryption state on a delivery service, with the checks the device routes make.
const server = (username: string) => {
  let account: { pub: string; seq: number } | null = null
  const devices: Device[] = []
  const sessions = new Map<string, string>()
  const approvals = new Map<string, string>()
  const calls: string[] = []
  const rotations: RotationRecord[] = []
  const as = (session: string): DevicesApi => ({
    me: async (): Promise<E2eeMe> => {
      const id = sessions.get(session)
      const d = devices.find(x => x.id === id && x.state !== 'revoked')
      return {
        account: account
          ? {
              identity_pub: account.pub,
              identity_seq: account.seq,
              approved_only: false,
              account_sig: '',
              account_at: 0,
            }
          : null,
        device: d ? { id: d.id, state: d.state, keypackages: 32, last_resort_at: 0 } : null,
        backup: null,
      }
    },
    putIdentity: async body => {
      calls.push('putIdentity')
      if (body.rotation && account && body.rotation.old_pub === account.pub) {
        const seq = account.seq + 1
        // A key of the older suite supersedes every device it certified.
        if (unb64u(account.pub)?.length === 32)
          for (const d of devices) if (d.state !== 'revoked') d.state = 'revoked'
        const sig = body.rotation.sig ?? null
        if (sig) {
          const bytes = rotateBytes(username, unb64u(account.pub)!, unb64u(body.identity_pub)!, seq)
          if (!hybrid.verify(unb64u(sig)!, bytes, unb64u(account.pub)!))
            throw refused(400, 'Bad rotation')
        }
        for (const c of body.certs ?? []) {
          const d = devices.find(x => x.id === c.device_id && x.state !== 'revoked')
          if (!d) throw refused(400, 'Unknown device')
          if (!certified(username, { ...d, cert: c.cert }, body.identity_pub))
            throw refused(400, 'Bad cert')
          d.cert = c.cert
        }
        rotations.push({
          seq,
          old_pub: account.pub,
          new_pub: body.identity_pub,
          sig,
          device_id: sessions.get(session) ?? null,
          at: NOW / 1000,
        })
        account = { pub: body.identity_pub, seq }
        return { identity_pub: body.identity_pub, identity_seq: seq }
      }
      if (account) throw refused(409, 'Identity changed. Try again.')
      if (!('fresh_session' in body.reauth)) throw refused(400, 'Confirm')
      account = { pub: body.identity_pub, seq: 1 }
      return { identity_pub: body.identity_pub, identity_seq: 1 }
    },
    registerDevice: async body => {
      calls.push('registerDevice')
      const d: Device = {
        id: body.device_id,
        username,
        kind: 'device',
        signature_pub: body.signature_pub,
        history_pub: body.history_pub,
        cert: body.cert ?? null,
        label: body.label,
        state: 'pending',
        revoked_reason: null,
        created_at: NOW / 1000,
        approved_at: null,
        revoked_at: null,
      }
      if (body.cert) {
        if (devices.some(x => x.state !== 'revoked') || !account) throw refused(400, 'Not first')
        if (!certified(username, d, account.pub)) throw refused(400, 'Bad cert')
        d.state = 'active'
        d.approved_at = d.created_at
      }
      devices.push(d)
      sessions.set(session, d.id)
      return { device: d }
    },
    bindChallenge: async id => {
      if (!devices.some(x => x.id === id && x.state !== 'revoked')) throw refused(404, 'Not found')
      return { nonce: 'n1', expires_at: 0 }
    },
    bind: async id => {
      sessions.set(session, id)
      return { ok: true }
    },
    directory: async (): Promise<Directory> => ({
      identity_pub: account?.pub ?? null,
      identity_seq: account?.seq ?? null,
      account: null,
      devices,
      rotations,
    }),
    approve: async (id, body) => {
      const d = devices.find(x => x.id === id && x.state === 'pending')
      if (!d || !account) throw refused(404, 'Not found')
      const next = { ...d, cert: body.cert }
      if (!certified(username, next, account.pub)) throw refused(400, 'Bad cert')
      Object.assign(d, { cert: body.cert, state: 'active', approved_at: NOW / 1000 })
      approvals.set(id, body.secrets)
      return { device: d }
    },
    approval: async id => {
      const secrets = approvals.get(id)
      approvals.delete(id)
      if (!secrets || sessions.get(session) !== id) throw refused(404, 'Not found')
      return { secrets }
    },
    share: async () => ({ share: b64u(new Uint8Array(32)) }),
    revoke: async (id, body) => {
      calls.push(body.record ? 'revoke:record' : body.reauth ? 'revoke:reauth' : 'revoke:own')
      const d = devices.find(x => x.id === id)
      if (d) d.state = 'revoked'
      return { ok: true }
    },
    putAccount: async () => ({ ok: true }),
    rename: async (id, label) => {
      const d = devices.find(x => x.id === id)!
      d.label = label
      return { device: d }
    },
  })
  // State from before the hybrid keys: the account key and a device with bare Ed25519 keys.
  const older = (pub: string, device: Device, session: string) => {
    account = { pub, seq: 1 }
    devices.push(device)
    sessions.set(session, device.id)
  }
  return { as, devices, calls, account: () => account, rotations, older }
}

const depsOf = (api: DevicesApi, mls: Mls): DevicesDeps => ({
  ds: api,
  mls,
  limits: { keypackages_per_device: 4, keypackage_days: 56 },
  now: () => NOW,
  label: 'Firefox on Linux',
})

const fresh = async (): Promise<ReAuthBody> => ({ fresh_session: true })

describe('device setup', () => {
  test('first device sets the AEK with a reauth; a second registers pending', async () => {
    const ds = server('alice')
    const one = depsOf(ds.as('s1'), await realEngine())
    expect(await setUp(one, { username: 'alice', shared: false })).toEqual({ kind: 'first' })
    expect(ds.calls).toEqual([])
    expect(await setUp(one, { username: 'alice', shared: false, reauth: fresh })).toEqual({
      kind: 'registered',
      state: 'active',
    })
    expect((await one.mls.identity())?.pub).toBe(ds.account()?.pub)
    const two = depsOf(ds.as('s2'), await realEngine())
    expect(await setUp(two, { username: 'alice', shared: false, reauth: fresh })).toEqual({
      kind: 'registered',
      state: 'pending',
    })
    expect(await two.mls.identity()).toBeNull()
    expect(await setUp(two, { username: 'alice', shared: false })).toEqual({ kind: 'bound' })
  })

  test('a first device cut short after its key was set registers as it is, certified', async () => {
    const ds = server('alice')
    const api = ds.as('s1')
    let fail = true
    const flaky: DevicesApi = {
      ...api,
      registerDevice: async body => {
        if (fail) {
          fail = false
          throw refused(502, 'Bad gateway')
        }
        return api.registerDevice(body)
      },
    }
    const mls = await realEngine()
    const d = depsOf(flaky, mls)
    const cut = await setUp(d, { username: 'alice', shared: false, reauth: fresh }).then(
      () => false,
      () => true
    )
    expect(cut).toBe(true)
    const made = (await mls.device())!
    expect((await mls.identity())?.pub).toBe(ds.account()?.pub)
    expect(await setUp(d, { username: 'alice', shared: false })).toEqual({
      kind: 'registered',
      state: 'active',
    })
    expect((await mls.device())!.id).toBe(made.id)
    expect(ds.devices.map(x => [x.id, x.state])).toEqual([[made.id, 'active']])
  })

  test('a 409 Identity changed makes the device register pending', async () => {
    const ds = server('alice')
    const first = depsOf(ds.as('s1'), await realEngine())
    await setUp(first, { username: 'alice', shared: false, reauth: fresh })
    const raced = ds.as('s2')
    const late: DevicesApi = {
      ...raced,
      me: async () => ({ ...(await raced.me()), account: null }),
    }
    const two = depsOf(late, await realEngine())
    expect(await setUp(two, { username: 'alice', shared: false, reauth: fresh })).toEqual({
      kind: 'registered',
      state: 'pending',
    })
    expect(await two.mls.identity()).toBeNull()
  })

  test('keys kept from an earlier session bind the next one', async () => {
    const ds = server('alice')
    const mls = await realEngine()
    await setUp(depsOf(ds.as('s1'), mls), { username: 'alice', shared: false, reauth: fresh })
    const id = (await mls.device())!.id
    expect(await setUp(depsOf(ds.as('s2'), mls), { username: 'alice', shared: false })).toEqual({
      kind: 'bound',
    })
    expect((await mls.device())!.id).toBe(id)
    expect(ds.devices.length).toBe(1)
  })
})

describe('a device made before the hybrid keys', () => {
  const GID = 'ab'.repeat(16)
  const OLD_ID = '0e'.repeat(16)
  const bare = (n: number) => b64u(new Uint8Array(32).fill(n))

  // An engine whose storage holds a device of the older suite and one epoch it read.
  const olderEngine = async () => {
    const scope = `devices_${(scopes += 1)}`
    const db = await openStore(scope)
    const { wrap } = await localKeys(db)
    const info = {
      id: OLD_ID,
      username: 'alice',
      signaturePub: bare(5),
      historyPub: bare(6),
      shared: false,
    }
    const secrets = {
      secret: new Uint8Array(32).fill(7),
      history: new Uint8Array(32).fill(8),
      packages: new Uint8Array(),
    }
    await writeDevice(db, await sealDevice(wrap, info, secrets))
    const epoch = { epoch: 3, content: new Uint8Array(32).fill(9), start: 1, end: null }
    await addExports(db, wrap, GID, [
      { ...epoch, ephemeral: new Uint8Array(), call: new Uint8Array() },
    ])
    db.close()
    const e = engine({ wasm: realWasm, open: openStore, wipe })
    await e.start(scope, true)
    const kept = async () => {
      const again = await openStore(scope)
      const { wrap: key } = await localKeys(again)
      const out = await readExports(again, key, GID)
      again.close()
      return out.map(x => x.epoch)
    }
    return { mls: e as unknown as Mls, kept }
  }

  const oldDevice = (): Device => ({
    id: OLD_ID,
    username: 'alice',
    kind: 'device',
    signature_pub: bare(5),
    history_pub: bare(6),
    cert: { issued_at: 1, identity_seq: 1, sig: b64u(new Uint8Array(64)) },
    label: 'Old',
    state: 'active',
    revoked_reason: null,
    created_at: 1,
    approved_at: 1,
    revoked_at: null,
  })

  test('under an older account key it makes the new key, once confirmed, and keeps its epochs', async () => {
    const ds = server('alice')
    ds.older(bare(4), oldDevice(), 's1')
    const { mls, kept } = await olderEngine()
    expect(await mls.older()).toBe(true)
    const d = depsOf(ds.as('s1'), mls)
    expect(await setUp(d, { username: 'alice', shared: false })).toEqual({
      kind: 'first',
      renewed: true,
    })
    expect(ds.calls).toEqual([])
    expect(await setUp(d, { username: 'alice', shared: false, reauth: fresh })).toEqual({
      kind: 'registered',
      state: 'active',
      renewed: true,
    })
    expect(ds.calls).toEqual(['putIdentity', 'registerDevice'])
    expect(await mls.older()).toBe(false)
    expect(ds.devices.find(x => x.id === OLD_ID)?.state).toBe('revoked')
    const key = unb64u(ds.account()!.pub)!
    expect(key[0]).toBe(2)
    expect(ds.rotations.at(-1)).toMatchObject({ old_pub: bare(4), sig: null })
    expect((await mls.identity())?.pub).toBe(ds.account()!.pub)
    expect(await kept()).toEqual([3])
  })

  test('a re-enroll cut short after the new device was made resumes it, keeping its epochs', async () => {
    const ds = server('alice')
    ds.older(bare(4), oldDevice(), 's1')
    const { mls, kept } = await olderEngine()
    const d = depsOf(ds.as('s1'), mls)
    const refusing = async (): Promise<ReAuthBody> => {
      throw refused(401, 'Confirm with your password')
    }
    const cut = await setUp(d, { username: 'alice', shared: false, reauth: refusing }).then(
      () => false,
      () => true
    )
    expect(cut).toBe(true)
    const made = (await mls.device())!
    expect(made.id).not.toBe(OLD_ID)
    expect(await mls.older()).toBe(false)
    expect(await setUp(d, { username: 'alice', shared: false })).toEqual({
      kind: 'first',
      renewed: true,
    })
    expect(await setUp(d, { username: 'alice', shared: false, reauth: fresh })).toEqual({
      kind: 'registered',
      state: 'active',
      renewed: true,
    })
    expect((await mls.device())!.id).toBe(made.id)
    expect(ds.devices.find(x => x.id === OLD_ID)?.state).toBe('revoked')
    expect(await kept()).toEqual([3])
  })

  test('under a hybrid account key it waits for approval like a new device', async () => {
    const ds = server('alice')
    const first = depsOf(ds.as('s1'), await realEngine())
    await setUp(first, { username: 'alice', shared: false, reauth: fresh })
    const { mls, kept } = await olderEngine()
    expect(await setUp(depsOf(ds.as('s2'), mls), { username: 'alice', shared: false })).toEqual({
      kind: 'registered',
      state: 'pending',
      renewed: true,
    })
    expect((await mls.device())?.id).not.toBe(OLD_ID)
    expect(await mls.identity()).toBeNull()
    expect(await kept()).toEqual([3])
  })
})

describe('approval by QR', () => {
  const pair = async () => {
    const ds = server('alice')
    const e = depsOf(ds.as('s1'), await realEngine())
    await setUp(e, { username: 'alice', shared: false, reauth: fresh })
    const d = depsOf(ds.as('s2'), await realEngine())
    await setUp(d, { username: 'alice', shared: false })
    const dev = (await d.mls.device())!
    const ask = await d.mls.ask()
    const qr = approveQr({
      username: 'alice',
      deviceId: dev.id,
      keys: keysHash(dev.signaturePub, dev.historyPub)!,
      code: ask.code,
    })
    return { ds, e, d, dev, qr }
  }

  test('approve QR round-trips and rejects other users and stale devices', async () => {
    const { e, dev, qr } = await pair()
    const q = parseApproveQr(qr)!
    expect(q.deviceId).toBe(dev.id)
    expect(qr.length).toBeLessThan(200)
    expect(parseApproveQr(qr.replace('rchat-approve:2', 'rchat-approve:1'))).toBeNull()
    expect(parseApproveQr(`${qr}:x`)).toBeNull()
    expect(await approveByQr(e, 'bob', q)).toBe('mismatch')
    expect(await approveByQr(e, 'alice', { ...q, keys: q.code + q.code.slice(0, 21) })).toBe(
      'mismatch'
    )
    expect(await approveByQr(e, 'alice', { ...q, deviceId: 'cd'.repeat(16) })).toBe('not_pending')
    expect(await approveByQr(e, 'alice', q)).toBe('approved')
    expect(await approveByQr(e, 'alice', q)).toBe('not_pending')
  })

  test('the bundle opens only with the scanned code', async () => {
    const { e, d, dev, qr, ds } = await pair()
    const q = parseApproveQr(qr)!
    const other = b64u(crypto.getRandomValues(new Uint8Array(16)))
    expect(await approveByQr(e, 'alice', { ...q, code: other })).toBe('approved')
    expect(await receiveApproval(d, 'alice', dev.id)).toBe('bad_code')
    expect(await d.mls.identity()).toBeNull()
    ds.devices.find(x => x.id === dev.id)!.state = 'pending'
    expect(await approveByQr(e, 'alice', q)).toBe('approved')
    expect(await receiveApproval(d, 'alice', dev.id)).toBe('installed')
    expect((await d.mls.identity())?.pub).toBe(ds.account()?.pub)
  })
})

const directory = (o: Partial<Directory>): Directory => ({
  identity_pub: null,
  identity_seq: null,
  account: null,
  devices: [],
  rotations: [],
  ...o,
})

const device = (o: Partial<Device>): Device => ({
  id: 'ab'.repeat(16),
  username: 'alice',
  kind: 'device',
  signature_pub: '',
  history_pub: '',
  cert: null,
  label: 'Phone',
  state: 'pending',
  revoked_reason: null,
  created_at: 1_700_000_000,
  approved_at: null,
  revoked_at: null,
  ...o,
})

describe('alarms', () => {
  test('alarms come from commits, not from e2ee_device events', () => {
    const pending = device({})
    const state = (holds: RChatState['e2ee']['holds']) =>
      ({
        e2ee: {
          ...E2EE_EMPTY,
          device: { id: 'ff'.repeat(16), state: 'active' },
          own: [pending],
          holds,
        },
      }) as unknown as RChatState
    expect(alarms(state({}).e2ee)).toEqual([])
    const leaf = {
      leaf: 1,
      kind: 'd' as const,
      username: 'alice',
      device: pending.id,
      signaturePub: '',
    }
    const held = { g1: { dmUnapproved: [], ownUnapproved: [leaf], serverUnapproved: 0 } }
    expect(alarms(state(held).e2ee)).toEqual([
      { kind: 'own_unapproved', at: pending.created_at, device: pending.id, label: 'Phone' },
    ])
    expect(unapprovedAlarms([leaf], [{ ...pending, state: 'active' }])).toEqual([])
    const asPending = state(held)
    asPending.e2ee.device = { id: 'ff'.repeat(16), state: 'pending' }
    expect(alarms(asPending.e2ee)).toEqual([])
  })

  test('the own key alarm needs a verifiable rotation to stay silent', () => {
    const k1 = hybrid.keygen()
    const k2 = hybrid.keygen()
    const p1 = b64u(k1.publicKey)
    const p2 = b64u(k2.publicKey)
    const held = { pub: p1, seq: 1 }
    const by = device({ id: 'cd'.repeat(16), state: 'active', approved_at: 1, label: 'Laptop' })
    by.cert = { issued_at: 1, identity_seq: 1, sig: '' }
    expect(ownKeyAlarm('alice', held, 1, directory({ identity_pub: p1, identity_seq: 1 }))).toBe(
      null
    )
    const sig = b64u(hybrid.sign(rotateBytes('alice', k1.publicKey, k2.publicKey, 2), k1.secretKey))
    const signed: RotationRecord = {
      seq: 2,
      old_pub: p1,
      new_pub: p2,
      sig,
      device_id: by.id,
      at: 1_750_000_000,
    }
    const rotated = directory({
      identity_pub: p2,
      identity_seq: 2,
      devices: [by],
      rotations: [signed],
    })
    expect(ownKeyAlarm('alice', held, 1, rotated)).toBe(null)
    const unsigned = { ...rotated, rotations: [{ ...signed, sig: null }] }
    expect(ownKeyAlarm('alice', held, 1, unsigned)).toEqual({
      kind: 'own_key_replaced',
      at: signed.at,
      device: by.id,
      label: 'Laptop',
    })
    const forged = {
      ...rotated,
      rotations: [{ ...signed, sig: b64u(unb64u(sig)!.map((x, i) => (i ? x : x ^ 1))) }],
    }
    expect(ownKeyAlarm('alice', held, 1, forged)?.kind).toBe('own_key_replaced')
    const stranger = { ...rotated, devices: [] }
    expect(ownKeyAlarm('alice', held, 1, stranger)?.kind).toBe('own_key_replaced')
    expect(
      ownKeyAlarm('alice', held, 3, directory({ identity_pub: p1, identity_seq: 1 }))?.kind
    ).toBe('own_key_replaced')
    expect(ownKeyAlarm('alice', null, 0, rotated)).toBe(null)
  })
})

describe('the device list', () => {
  test('revoke signs the record when the AEK is held, else asks for a reauth', async () => {
    const ds = server('alice')
    const e = depsOf(ds.as('s1'), await realEngine())
    await setUp(e, { username: 'alice', shared: false, reauth: fresh })
    const d = depsOf(ds.as('s2'), await realEngine())
    await setUp(d, { username: 'alice', shared: false })
    const third = depsOf(ds.as('s3'), await realEngine())
    await setUp(third, { username: 'alice', shared: false })
    const [, two, three] = ds.devices
    expect(await revokeOther(e, two.id, 'lost')).toBe('revoked')
    expect(await revokeOther(d, three.id, 'retired')).toBe('needs_reauth')
    expect(await revokeOther(d, three.id, 'retired', { password: 'pw' })).toBe('revoked')
    expect(ds.calls.filter(c => c.startsWith('revoke'))).toEqual(['revoke:record', 'revoke:reauth'])
  })

  test('rotation recertifies the remaining devices and skips revoked ones', async () => {
    const ds = server('alice')
    const e = depsOf(ds.as('s1'), await realEngine())
    await setUp(e, { username: 'alice', shared: false, reauth: fresh })
    const two = depsOf(ds.as('s2'), await realEngine())
    await setUp(two, { username: 'alice', shared: false })
    const dev2 = (await two.mls.device())!
    const ask = await two.mls.ask()
    const keys = keysHash(dev2.signaturePub, dev2.historyPub)!
    const q = parseApproveQr(approveQr({ username: 'alice', deviceId: dev2.id, keys, ...ask }))!
    expect(await approveByQr(e, 'alice', q)).toBe('approved')
    const gone = depsOf(ds.as('s3'), await realEngine())
    await setUp(gone, { username: 'alice', shared: false })
    const pending = depsOf(ds.as('s4'), await realEngine())
    await setUp(pending, { username: 'alice', shared: false })
    await revokeOther(e, ds.devices[2].id, 'lost')
    const listed = {
      ...ds.devices[1],
      id: 'ee'.repeat(16),
      signature_pub: b64u(hybrid.getPublicKey(new Uint8Array(32).fill(61))),
      cert: { issued_at: 1, identity_seq: 1, sig: b64u(new Uint8Array(64)) },
    }
    ds.devices.push(listed)
    const oldPub = ds.account()!.pub
    expect(await makeNewKey(e, 'alice', fresh_())).toBe(2)
    const now = ds.account()!
    expect(now.pub).not.toBe(oldPub)
    expect((await e.mls.identity())?.pub).toBe(now.pub)
    const [one, second, revoked, waiting] = ds.devices
    expect(certified('alice', one, now.pub)).toBe(true)
    expect(certified('alice', second, now.pub)).toBe(true)
    expect(revoked.cert).toBeNull()
    expect(waiting.cert).toBeNull()
    expect(certified('alice', ds.devices[4], now.pub)).toBe(false)
    expect(ds.rotations[0].sig).not.toBeNull()
    const dir = await ds.as('s1').directory('alice')
    expect(ownKeyAlarm('alice', { pub: oldPub, seq: 1 }, 1, dir)).toBe(null)
  })

  test('rotateNow is hidden for large groups when rotations_per_day is 0', () => {
    const limits = { small_group_leaves: 50, rotations_per_day: 0 }
    expect(rotateNowShown(2, limits)).toBe(true)
    expect(rotateNowShown(50, limits)).toBe(true)
    expect(rotateNowShown(51, limits)).toBe(false)
    expect(rotateNowShown(51, { ...limits, rotations_per_day: 1 })).toBe(true)
  })
})

const fresh_ = (): ReAuthBody => ({ fresh_session: true })
