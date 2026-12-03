// The MLS owner's side: what the worker of the tab that owns the device runs. It holds the
// device's MLS engine (the encryption module), opens and keeps its storage, and answers the
// calls the page sends through `mls_client.ts`. Raw key bytes exist only here.
import { x25519 } from '@noble/curves/ed25519.js'
import { b64u, hex, unb64u, unhex } from './bytes'
import {
  dropGroup,
  groupFacts,
  groupIds,
  groupMetas,
  localKeys,
  openDevice,
  openStore,
  readDevice,
  readGroup,
  sealDevice,
  sharedLocalKey,
  wipe,
  writeDevice,
  writeMerge,
  type DeviceRow,
  type E2eeDb,
  type EpochExport,
  type GroupMeta,
  type LeafInterval,
  type LocalKeys,
} from './storage'
import {
  arr,
  bool,
  choice,
  int,
  obj,
  opt,
  orNull,
  parseJson,
  str,
  type Infer,
  type Schema,
} from '../schema'
import { e2eeModule, loadE2ee, type E2eeWasm, type MlsCommit, type MlsDevice } from './wasm'

export interface DeviceInfo {
  id: string
  username: string
  signaturePub: string
  historyPub: string
  shared: boolean
}

export const LOCKED = 'This shared device needs its session to open'
export const NO_DEVICE = 'Set up encryption on this device first'
// What `merge` and `confirm` throw when the commit took this device out of the group.
export const REMOVED = 'Removed from the group'

// A leaf as the encryption module names it; `signature_pub` is hex.
export type MemberLeaf = Infer<typeof LEAF>

// What a commit changes, as the encryption module reads it.
export type StagedCommit = Infer<typeof STAGED>

export type StageOut =
  { kind: 'proposal'; ref: string } | { kind: 'commit'; staged: StagedCommit; leaves: MemberLeaf[] }

// A commit of this device's own, base64url, before the delivery service took it.
export interface OwnCommit {
  commit: string
  groupInfo: string
  welcome: string | null
  staged: StagedCommit
}

// A group a Welcome joined, held until the page keeps or drops it. `ext` is the binding's
// bytes and `externalSenders` the external senders' keys, all hex.
export interface Joined {
  gid: string
  ext: string
  externalSenders: string[]
  leaves: MemberLeaf[]
}

type Secrets = Infer<typeof SECRETS>

const hexBytes = (h: string) => {
  const b = unhex(h)
  if (!b) throw new Error('Invalid group message')
  return b
}

const b64Bytes = (t: string) => {
  const b = unb64u(t)
  if (!b) throw new Error('Invalid group message')
  return b
}

// The encryption module's answers, read against their shapes.
const LEAF = obj({
  index: int(),
  kind: choice('d', 'g', 'c'),
  username: str(),
  device_id: str(),
  signature_pub: str(),
})
const HOLDER = obj({
  kind: choice('d', 'g', 'c'),
  username: str(),
  device_id: str(),
  signature_pub: str(),
})
const LEAVES = arr(LEAF)
const STAGED = obj({
  epoch: int(),
  added: arr(HOLDER),
  updated: arr(LEAF),
  removed: arr(int()),
  committer: orNull(int()),
  path: bool,
  by_value: arr(str()),
  refs: arr(str()),
  removes_by_value: arr(int()),
})
const SECRETS = obj({ epoch: int(), content: str(), ephemeral: str(), call: str() })
const STAGE = obj({ kind: choice('proposal', 'commit'), ref: opt(str()), staged: opt(STAGED) })
const BINDING = obj({ ext: str(), external_senders: arr(str()) })
const JOINED = obj({ gid: str(), ext: str(), external_senders: arr(str()) })

const read = <T>(text: string, schema: Schema<T>): T => {
  const out = parseJson(text, schema)
  if (!out.ok) throw new Error('Invalid group message')
  return out.value
}

const exportOf = (x: Secrets, start: number): EpochExport => ({
  epoch: x.epoch,
  content: hexBytes(x.content),
  ephemeral: hexBytes(x.ephemeral),
  call: hexBytes(x.call),
  start,
  end: null,
})

// The leaf map after an epoch: intervals of device and compliance leaves, closed at the epoch
// before the one where their leaf went or changed hands, opened for new ones.
export const nextLeafMap = (
  prev: readonly LeafInterval[],
  leaves: readonly MemberLeaf[],
  epoch: number
): LeafInterval[] => {
  const signed = leaves.filter(l => l.kind !== 'g')
  const same = (i: LeafInterval, l: MemberLeaf) =>
    i.leaf === l.index &&
    i.device === l.device_id &&
    i.signaturePub === b64u(hexBytes(l.signature_pub))
  const kept = prev.map(i =>
    i.to === null && !signed.some(l => same(i, l)) ? { ...i, to: Math.max(i.from, epoch - 1) } : i
  )
  const opened = signed
    .filter(l => !kept.some(i => i.to === null && same(i, l)))
    .map(l => ({
      leaf: l.index,
      device: l.device_id,
      signaturePub: b64u(hexBytes(l.signature_pub)),
      from: epoch,
      to: null,
    }))
  return [...kept, ...opened]
}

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
  // The highest message id the page saw per group and epoch, for the next merge to keep.
  seen: Map<string, { epoch: number; highestId: number }>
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
  // Where the encryption module is served; `start` names it (the worker has no page to ask).
  let base = ''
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
    for (const gid of await groupIds(o.db)) {
      const rec = await readGroup(o.db, o.sealing, gid)
      try {
        if (rec) mls.importGroup(rec.blob)
      } catch {
        // A group that doesn't load is read again from the log or joined again.
      }
    }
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
  // Keeps the group as the engine now holds it: its blob at the current epoch, that epoch's
  // secrets starting at `at`, the end of the epoch kept before, and the leaf map.
  const keepGroup = async (gid: string, at: number, after: number, own: boolean) => {
    const { o, mls, sealing } = await ready()
    const g = hexBytes(gid)
    const facts = await groupFacts(o.db, gid)
    const secrets = read(mls.exports(g), SECRETS)
    const leaves = read(mls.members(g), LEAVES)
    const seen = o.seen.get(gid)
    const prevEpoch = facts?.meta.epoch
    await writeMerge(
      o.db,
      sealing,
      {
        gid,
        epoch: secrets.epoch,
        after: Math.max(after, facts?.meta.after ?? 0),
        at,
        ownAt: own ? at : (facts?.meta.ownAt ?? null),
        blob: mls.exportGroup(g),
        exports: [exportOf(secrets, at)],
        leafMap: nextLeafMap(facts?.leafMap ?? [], leaves, secrets.epoch),
        seen: [
          ...(facts?.seen ?? []),
          ...(seen && seen.epoch === prevEpoch ? [{ ...seen, end: at }] : []),
        ].slice(-64),
      },
      prevEpoch === undefined || prevEpoch === secrets.epoch
        ? undefined
        : { epoch: prevEpoch, end: at }
    )
    o.seen.delete(gid)
    return secrets.epoch
  }
  const forgetGroup = async (o: Opened, gid: string) => {
    o.mls?.forget(hexBytes(gid))
    o.seen.delete(gid)
    await dropGroup(o.db, gid)
  }
  const removedOr = async <T>(o: Opened, gid: string, step: () => T | Promise<T>) => {
    try {
      return await step()
    } catch (e) {
      if (e instanceof Error && /removed/i.test(e.message)) {
        await forgetGroup(o, gid)
        throw new Error(REMOVED, { cause: e })
      }
      throw e
    }
  }
  const ownCommit = (c: MlsCommit): OwnCommit => {
    try {
      return {
        commit: b64u(c.commit),
        groupInfo: b64u(c.groupInfo),
        welcome: c.welcome ? b64u(c.welcome) : null,
        staged: read(c.staged, STAGED),
      }
    } finally {
      c.free()
    }
  }
  const groupMethods = {
    // The groups this device keeps, as the page tracks them.
    async groups(): Promise<GroupMeta[]> {
      return groupMetas(opened().db)
    },
    // Starts group `gid` bound to `ext` (hex) with the delivery service `dsPub` (base64url) as
    // its external sender. It is kept once the delivery service took it (`keep`).
    async create(gid: string, ext: string, dsPub: string) {
      const { mls } = await ready()
      const made = mls.createGroup(hexBytes(gid), hexBytes(ext), b64Bytes(dsPub))
      try {
        return { groupInfo: b64u(made.groupInfo), tree: b64u(made.tree) }
      } finally {
        made.free()
      }
    },
    // Keeps a group this device created or joined by Welcome, at `at` (server seconds).
    async keep(gid: string, at: number, after: number): Promise<number> {
      const { o, mls, row, sealing } = await ready()
      const epoch = await keepGroup(gid, at, after, false)
      await persist(o, mls, row, sealing)
      return epoch
    },
    // Reads handshake `msg` (base64url): a proposal is stored, a commit held for `merge`.
    async stage(gid: string, msg: string): Promise<StageOut> {
      const { mls } = await ready()
      const g = hexBytes(gid)
      const leaves = read(mls.members(g), LEAVES)
      const out = read(mls.stage(g, b64Bytes(msg)), STAGE)
      if (out.kind === 'commit' && out.staged) return { kind: 'commit', staged: out.staged, leaves }
      if (out.kind === 'proposal' && out.ref !== undefined)
        return { kind: 'proposal', ref: out.ref }
      throw new Error('Invalid group message')
    },
    // Merges the commit `stage` read, logged as handshake `after` at `at`.
    async merge(gid: string, at: number, after: number): Promise<number> {
      const { o, mls } = await ready()
      await removedOr(o, gid, () => mls.merge(hexBytes(gid)))
      return keepGroup(gid, at, after, false)
    },
    async discard(gid: string): Promise<void> {
      const { mls } = await ready()
      mls.discard(hexBytes(gid))
    },
    // Commits exactly the stored proposals `refs` (hex); `path` renews this device's keys too.
    async commit(gid: string, refs: string[], path: boolean): Promise<OwnCommit> {
      const { mls } = await ready()
      const g = hexBytes(gid)
      return ownCommit(
        path
          ? mls.selfUpdate(g, JSON.stringify(refs))
          : mls.commitRefs(g, JSON.stringify(refs), false)
      )
    },
    // Takes effect of this device's own commit or join, logged as handshake `after` at `at`.
    async confirm(gid: string, at: number, after: number): Promise<number> {
      const { o, mls, row, sealing } = await ready()
      await removedOr(o, gid, () => mls.confirm(hexBytes(gid)))
      const epoch = await keepGroup(gid, at, after, true)
      await persist(o, mls, row, sealing)
      return epoch
    },
    // Joins by Welcome (base64url) with the tree of its epoch; held until `keep` or `drop`.
    async joinWelcome(welcome: string, tree: Uint8Array): Promise<Joined> {
      const { mls } = await ready()
      const joined = read(mls.joinWelcome(b64Bytes(welcome), tree), JOINED)
      return {
        gid: joined.gid,
        ext: joined.ext,
        externalSenders: joined.external_senders,
        leaves: read(mls.members(hexBytes(joined.gid)), LEAVES),
      }
    },
    // Joins group `gid` again with a commit of this device's own, from its GroupInfo and tree
    // (base64url); it takes effect at `confirm`.
    async externalJoin(gid: string, groupInfo: string, tree: string): Promise<OwnCommit> {
      const { mls } = await ready()
      mls.discard(hexBytes(gid))
      return ownCommit(mls.externalJoin(b64Bytes(groupInfo), b64Bytes(tree)))
    },
    async members(gid: string): Promise<MemberLeaf[]> {
      const { mls } = await ready()
      return read(mls.members(hexBytes(gid)), LEAVES)
    },
    async binding(gid: string): Promise<{ ext: string; externalSenders: string[] }> {
      const { mls } = await ready()
      const b = read(mls.binding(hexBytes(gid)), BINDING)
      return { ext: b.ext, externalSenders: b.external_senders }
    },
    // Notes the highest message id the page saw in the group's current epoch.
    async noteSeen(gid: string, epoch: number, id: number): Promise<void> {
      const o = opened()
      const at = o.seen.get(gid)
      if (!at || at.epoch !== epoch || at.highestId < id) o.seen.set(gid, { epoch, highestId: id })
    },
    // Forgets the group here and in storage.
    async drop(gid: string): Promise<void> {
      const o = opened()
      await forgetGroup(o, gid)
    },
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
      at = {
        scope,
        db,
        keys,
        row,
        sealing: row?.shared ? null : keys.wrap,
        mls: null,
        seen: new Map(),
      }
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
    ...groupMethods,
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
