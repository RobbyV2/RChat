// The MLS owner's side: what the worker of the tab that owns the device runs. It holds the
// device's MLS engine (the encryption module), opens and keeps its storage, and answers the
// calls the page sends through `mls_client.ts`. Raw key bytes exist only here.
import { x25519 } from '@noble/curves/ed25519.js'
import { b64u, hex, unb64u } from './bytes'
import {
  localKeys,
  openDevice,
  openStore,
  readDevice,
  sealDevice,
  sharedLocalKey,
  wipe,
  writeDevice,
  type DeviceRow,
  type E2eeDb,
  type LocalKeys,
} from './storage'
import { rulesBase } from '../perms_load'
import { e2eeModule, loadE2ee, type E2eeWasm, type MlsDevice } from './wasm'

export interface DeviceInfo {
  id: string
  username: string
  signaturePub: string
  historyPub: string
  shared: boolean
}

export const LOCKED = 'This shared device needs its session to open'
export const NO_DEVICE = 'Set up encryption on this device first'

export interface EngineDeps {
  // The encryption module, built under `base`.
  wasm: (base: string) => Promise<E2eeWasm>
  open: (scope: string) => Promise<E2eeDb>
  wipe: (scope: string) => Promise<void>
  keys?: () => Promise<LocalKeys>
}

export const webEngineDeps = (): EngineDeps => ({
  wasm: base => loadE2ee(e2eeModule(base)),
  open: openStore,
  wipe,
})

interface Opened {
  scope: string
  db: E2eeDb
  keys: LocalKeys
  row: DeviceRow | null
  // The key the device's secrets are sealed with; null while a shared device waits for its share.
  sealing: CryptoKey | null
  mls: MlsDevice | null
}

const infoOf = (row: DeviceRow): DeviceInfo => ({
  id: row.id,
  username: row.username,
  signaturePub: row.signaturePub,
  historyPub: row.historyPub,
  shared: row.shared,
})

export function engine(deps: EngineDeps = webEngineDeps()) {
  let at: Opened | null = null
  let base = rulesBase()
  const opened = () => {
    if (!at) throw new Error('Encryption storage is not open')
    return at
  }
  const loadMls = async (o: Opened) => {
    if (o.mls || !o.row || !o.sealing) return
    const s = await openDevice(o.sealing, o.row)
    const wasm = await deps.wasm(base)
    const mls = new wasm.MlsDevice(o.row.username, o.row.id, s.secret)
    if (s.packages.length) mls.importPackages(s.packages)
    s.secret.fill(0)
    o.mls = mls
  }
  const ready = async () => {
    const o = opened()
    if (!o.row) throw new Error(NO_DEVICE)
    if (!o.sealing) throw new Error(LOCKED)
    await loadMls(o)
    if (!o.mls) throw new Error(NO_DEVICE)
    return { o, mls: o.mls, row: o.row, sealing: o.sealing }
  }
  // Writes the device's KeyPackage store back, sealed, before its KeyPackages leave the worker.
  const persist = async (o: Opened, mls: MlsDevice, row: DeviceRow, sealing: CryptoKey) => {
    const s = await openDevice(sealing, row)
    const next = await sealDevice(sealing, infoOf(row), {
      secret: s.secret,
      history: s.history,
      packages: mls.exportPackages(),
    })
    s.secret.fill(0)
    s.history.fill(0)
    await writeDevice(o.db, next)
    o.row = next
  }
  const methods = {
    // Opens the account's storage, with the encryption module under `from`. A shared computer's
    // device opens only with a session: without one its keys are wiped.
    async start(scope: string, session: boolean, from?: string): Promise<DeviceInfo | null> {
      if (from) base = from
      if (at?.scope === scope) return at.row ? infoOf(at.row) : null
      let db = await deps.open(scope)
      let row = await readDevice(db)
      if (row?.shared && !session) {
        db.close()
        await deps.wipe(scope)
        db = await deps.open(scope)
        row = null
      }
      const keys = await localKeys(db, deps.keys)
      at = { scope, db, keys, row, sealing: row?.shared ? null : keys.wrap, mls: null }
      return row ? infoOf(row) : null
    },
    // Opens a shared computer's device with the share its session holds.
    async unlock(share: string): Promise<boolean> {
      const o = opened()
      const raw = unb64u(share)
      if (!o.row?.shared || !raw) return false
      const key = await sharedLocalKey(o.keys.hmac, raw)
      try {
        await openDevice(key, o.row)
      } catch {
        return false
      }
      o.sealing = key
      return true
    },
    async device(): Promise<DeviceInfo | null> {
      const row = opened().row
      return row ? infoOf(row) : null
    },
    // Makes this browser's device: a device id, its signature key and its history key.
    async newDevice(username: string, shared: boolean, share?: string): Promise<DeviceInfo> {
      const o = opened()
      const raw = share === undefined ? null : unb64u(share)
      if (shared && !raw) throw new Error(LOCKED)
      const sealing = raw ? await sharedLocalKey(o.keys.hmac, raw) : o.keys.wrap
      const wasm = await deps.wasm(base)
      const id = hex(crypto.getRandomValues(new Uint8Array(16)))
      o.mls?.free()
      const mls = new wasm.MlsDevice(username, id, undefined)
      const history = crypto.getRandomValues(new Uint8Array(32))
      const secret = mls.signerSecret()
      const row = await sealDevice(
        sealing,
        {
          id,
          username,
          signaturePub: b64u(mls.signaturePub()),
          historyPub: b64u(x25519.getPublicKey(history)),
          shared,
        },
        { secret, history, packages: mls.exportPackages() }
      )
      secret.fill(0)
      history.fill(0)
      await writeDevice(o.db, row)
      Object.assign(o, { row, sealing, mls })
      return infoOf(row)
    },
    async sign(input: Uint8Array): Promise<Uint8Array> {
      const { mls } = await ready()
      return mls.sign(input)
    },
    // `n` new KeyPackages (base64url), kept in storage before they are handed out.
    async keyPackages(n: number, lastResort: boolean, now: number, days: number) {
      const { o, mls, row, sealing } = await ready()
      const made: string[] = []
      for (let i = 0; i < n; i++) made.push(b64u(mls.keyPackage(lastResort, now, days)))
      await persist(o, mls, row, sealing)
      return made
    },
    // Lets go of the storage, keeping it.
    async close(): Promise<void> {
      at?.mls?.free()
      at?.db.close()
      at = null
    },
    // Wipes the device's keys, then its storage.
    async forget(): Promise<void> {
      const o = at
      if (!o) return
      o.mls?.free()
      o.db.close()
      at = null
      await deps.wipe(o.scope)
    },
  }
  return methods
}

export type Engine = ReturnType<typeof engine>
export type EngineMethod = keyof Engine

// Answers one request `{e2ee: {id, method, args}}` of the page with `post`.
export const serve = (e: Engine, msg: unknown, post: (m: unknown) => void) => {
  const req = (msg as { e2ee?: { id?: unknown; method?: unknown; args?: unknown } }).e2ee
  if (!req || typeof req.id !== 'number' || typeof req.method !== 'string') return
  const { id, method } = req
  const args = Array.isArray(req.args) ? req.args : []
  const fn = Object.hasOwn(e, method)
    ? (e[method as EngineMethod] as (...a: unknown[]) => Promise<unknown>)
    : null
  if (!fn) return post({ e2ee: { id, ok: false, error: `Unknown call ${method}` } })
  fn(...args).then(
    value => post({ e2ee: { id, ok: true, value } }),
    (err: unknown) =>
      post({ e2ee: { id, ok: false, error: err instanceof Error ? err.message : String(err) } })
  )
}
