// The MLS owner's side: what the worker of the tab that owns the device runs. It holds the
// device's MLS engine (the encryption module), opens and keeps its storage, and answers the
// calls the page sends through `mls_client.ts`. Raw key bytes exist only here.
import { sha256 } from '../crypto/hash'
import { cryptoModule, ready as cryptoReady } from '../crypto/load'
import { decapsulator, hpkeOpen, hpkeSeal } from '../crypto/kem'
import { isRefused, type Refusal } from '../crypto/suite'
import { b64u, hex, unb64u, unhex, utf8 } from './bytes'
import { accountBytes, certBytes, revokeBytes, rotateBytes } from './certs'
import { KEY_SUITE, kemPubOf, profileKeyText, signWith, signaturePubOf } from './profile'
import {
  dropGroup,
  forgetOwnState,
  groupFacts,
  groupIds,
  groupMetas,
  localKeys,
  openAsk,
  openDevice,
  openIdentity,
  readAsk,
  readIdentity,
  readMarks,
  sealAsk,
  sealIdentity,
  writeAsk,
  writeIdentity,
  writeMarks,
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
  type Marks,
  readTrust,
  writeTrust,
  addExports,
  exportGroups,
  openBackup,
  readBackup,
  readExports,
  readUploaded,
  sealBackup as sealBackupRow,
  writeBackup,
  writeUploaded,
  readWindows,
  replaceExports,
  windowGroups,
  writeWindows,
  forgetBefore as forgetExports,
  type GroupRecord,
} from './storage'
import { KEYS, openBox, sealBox, type KeysImported } from './keys_payload'
import { advance, firstRatchets, keyOf, windowNow, type Ratchet } from './windows'
import { isTimer } from './ephemeral'
import {
  FRAME_KEY_GRACE_MS,
  MODE_SEQ_LIMIT,
  callSecret,
  frameKeyBytes,
  type CallEpochs,
  type CallKeyAsk,
} from './frame_keys'
import { time } from '../platform/time'
import {
  EPOCHS,
  HEADER,
  TRUST_ITEM,
  itemName,
  runsOf,
  type EpochsItem,
  type ItemKind,
} from './backup_keys'
import { backupPubsBytes } from './certs'
import {
  anything,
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
import { TRUST_RECORD, merge, type TrustRecord } from './trust'
import {
  parseInner,
  type AadFields,
  type Inner,
  type Opened as OpenedContent,
  type Row,
  type Scope,
} from './envelope'
import type { Pad } from './notices'
import { e2eeModule, loadE2ee, type E2eeWasm, type MlsCommit, type MlsDevice } from './wasm'

// A message sealed for its group: the envelope, its franking commitment and the epoch.
export interface SealedContent {
  env: string
  frank: string
  epoch: number
}

export interface DeviceInfo {
  id: string
  username: string
  signaturePub: string
  historyPub: string
  shared: boolean
}

// What an approval bundle opened to: installed, or not from the device that read this QR.
export type Received = 'installed' | 'bad_code'

// What a pending device shows in its QR besides a hash of its keys: the code an approving
// device must send back, base64url.
export interface Ask {
  code: string
}

// A pending device as an approving device scanned and the directory confirmed it.
export interface Scanned {
  deviceId: string
  signaturePub: string
  historyPub: string
  code: string
}

export interface Signed {
  issued_at: number
  identity_seq: number
  sig: string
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
const SEALED = obj({ env: str(), frank: str() })
const OPENED = obj({
  ok: bool,
  reason: opt(choice('sender', 'group', 'epoch', 'decrypt', 'signature', 'frank', 'timer')),
  raw: opt(str()),
  sig: opt(str()),
  aad: opt(str()),
})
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
const BUNDLE = obj({
  v: int(),
  code: str(),
  identity_sk: str(),
  identity_seq: int(),
  items_keys: arr(obj({ version: int(), key: str() })),
  backup_version: orNull(int()),
  phrase_pub: orNull(str()),
  trust: opt(arr(anything, { max: 10_000 })),
  history: opt(arr(anything, { max: 10_000 })),
})

// The most an approval bundle carries of the approving device's epochs, when the account has no
// key backup to restore them from.
const HISTORY_MAX = 48 * 1024

// A backup item ready to upload, sealed.
export interface ItemUpload {
  kind: ItemKind
  item: string
  version: number
  data: string
}

// Up to where an upload reaches: per group the newest epoch it carried and the newest one whose
// end it carried, and the trust store's hash.
export interface Uploaded {
  groups: Record<string, { sent: number; ended: number }>
  trust: string
}

// What restoring a page of items did: epochs kept, and items that didn't open.
export interface Restored {
  epochs: number
  failed: number
}

// A backup item as the server hands it back.
export interface ItemDown {
  kind: string
  item: string
  version: number
  data: string
}

// The records that read as trust records; others are left out.
const trustRows = (rows: readonly unknown[]): TrustRecord[] =>
  rows.flatMap(r => {
    const p = TRUST_RECORD.parse(r)
    return p.ok ? [p.value] : []
  })
const NO_IDENTITY = 'This device has no encryption key'

const keyBytes = (t: string) => {
  const b = unb64u(t)
  if (!b || !b.length) throw new Error('Invalid key')
  return b
}

// What a crypto module step gave, or its refusal as an error.
const unrefused = (out: Uint8Array | { refused: Refusal }): Uint8Array => {
  if (isRefused(out)) throw new Error(out.refused)
  return out
}

const sameBytes = (a: Uint8Array, b: Uint8Array) => {
  let diff = a.length ^ b.length
  for (let i = 0; i < Math.min(a.length, b.length); i++) diff |= a[i] ^ b[i]
  return diff === 0
}

const read = <T>(text: string, schema: Schema<T>): T => {
  const out = parseJson(text, schema)
  if (!out.ok) throw new Error('Invalid group message')
  return out.value
}

// An epoch's exports as kept: its ephemeral root never is, only the window keys made from it.
const exportOf = (x: Secrets, start: number): EpochExport => ({
  epoch: x.epoch,
  content: hexBytes(x.content),
  ephemeral: new Uint8Array(),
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

// Content in its envelope, sealed by the encryption module for the place `f` and signed by `mls`
// under a fresh nonce; null when it does not fit an envelope.
export const sealEnvelope = (
  wasm: E2eeWasm,
  mls: MlsDevice,
  root: Uint8Array,
  f: AadFields,
  inner: Inner,
  pad: Pad = 'standard',
  nonce: Uint8Array = crypto.getRandomValues(new Uint8Array(12))
) => {
  if (nonce.length !== 12) return null
  const out = wasm.sealContent(
    mls,
    root,
    JSON.stringify(f),
    utf8(JSON.stringify(inner)),
    pad,
    nonce
  )
  return out === undefined ? null : read(out, SEALED)
}

// A stored envelope opened by the encryption module and checked against the device that holds
// its leaf.
export const openEnvelope = (
  wasm: E2eeWasm,
  root: Uint8Array,
  env: string,
  f: AadFields,
  frank: string,
  signer: { pub: Uint8Array; username: string; device: string }
): OpenedContent => {
  const out = read(
    wasm.openContent(
      root,
      env,
      JSON.stringify(f),
      frank,
      signer.pub,
      signer.username,
      signer.device
    ),
    OPENED
  )
  const reason = out.reason ?? 'decrypt'
  if (out.raw === undefined || out.sig === undefined || out.aad === undefined)
    return { ok: false, reason: reason === 'sender' ? 'decrypt' : reason }
  const raw = hexBytes(out.raw)
  const inner = parseInner(raw)
  if (!inner) return { ok: false, reason: 'decrypt' }
  const signed = { inner, raw, sig: hexBytes(out.sig), aad: hexBytes(out.aad) }
  return out.ok ? { ok: true, ...signed } : { ok: false, reason: 'sender', ...signed }
}

export interface EngineDeps {
  // The encryption module, built under `base`.
  wasm: (base: string) => Promise<E2eeWasm>
  open: (scope: string) => Promise<E2eeDb>
  wipe: (scope: string) => Promise<void>
  keys?: () => Promise<LocalKeys>
  // The device's own clock, in ms.
  now?: () => number
}

export const webEngineDeps = (): EngineDeps => ({
  wasm: async base => {
    const [protocol] = await Promise.all([
      loadE2ee(e2eeModule(base)),
      cryptoReady(cryptoModule(base)),
    ])
    return protocol
  },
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
  // An account identity key made here and not yet taken by the server.
  fresh: Uint8Array | null
  // Every items key of a backup header made or opened here and not yet kept, newest first.
  freshItems: { version: number; key: Uint8Array }[] | null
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
      if (rec) await windowsFromRoots(o.db, o.sealing, rec)
      if (rec) await endedCallRoots(o.db, o.sealing, rec)
    }
    o.mls = mls
  }
  // An ephemeral root kept by an earlier version: the current epoch's window keys are made from
  // it, then every root is wiped.
  const windowsFromRoots = async (db: E2eeDb, sealing: CryptoKey, rec: GroupRecord) => {
    const rooted = rec.exports.filter(e => e.ephemeral.length)
    if (!rooted.length) return
    const cur = rooted.find(e => e.epoch === rec.epoch && e.end === null)
    const have = await readWindows(db, sealing, rec.gid)
    if (cur && !have.some(r => r.epoch === cur.epoch))
      await writeWindows(
        db,
        sealing,
        firstRatchets(rec.gid, cur.epoch, cur.ephemeral, cur.start, nowSecs()),
        []
      )
    await replaceExports(
      db,
      sealing,
      rec.gid,
      rooted.map(e => ({ ...e, ephemeral: new Uint8Array() }))
    )
    rooted.forEach(e => e.ephemeral.fill(0))
  }
  // Call roots of ended epochs kept by an earlier version are wiped.
  const endedCallRoots = async (db: E2eeDb, sealing: CryptoKey, rec: GroupRecord) => {
    const ended = rec.exports.filter(e => e.end !== null && e.call.length)
    if (!ended.length) return
    await replaceExports(
      db,
      sealing,
      rec.gid,
      ended.map(e => ({ ...e, ephemeral: new Uint8Array(), call: new Uint8Array() }))
    )
    ended.forEach(e => e.call.fill(0))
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
  // The content secret of `gid` at `epoch`, from what this device kept; read once per group.
  const roots = new Map<string, Map<number, Uint8Array>>()
  const contentRoot = async (o: Opened, sealing: CryptoKey, gid: string, epoch: number) => {
    let known = roots.get(gid)
    if (!known?.has(epoch)) {
      known = new Map((await readExports(o.db, sealing, gid)).map(e => [e.epoch, e.content]))
      roots.set(gid, known)
    }
    return known.get(epoch) ?? null
  }
  const nowSecs = () => Math.floor((deps.now ? deps.now() : time().now()) / 1000)
  // The window keys of a group as kept, stepped to now: keys whose time is up are deleted
  // before anything is read from them.
  const ratchets = async (o: Opened, sealing: CryptoKey, gid: string) => {
    const kept = await readWindows(o.db, sealing, gid)
    const now = nowSecs()
    const live: Ratchet[] = []
    const moved: Ratchet[] = []
    const gone: Ratchet[] = []
    for (const r of kept) {
      const window = r.window
      const next = advance(r, now)
      if (!next) gone.push(r)
      else {
        live.push(next)
        if (next.window !== window) moved.push(next)
      }
    }
    if (moved.length || gone.length) await writeWindows(o.db, sealing, moved, gone)
    return live
  }
  // Keeps the group as the engine now holds it: its blob at the current epoch, that epoch's
  // secrets starting at `at`, the end of the epoch kept before, and the leaf map.
  const keepGroup = async (gid: string, at: number, after: number, own: boolean) => {
    const { o, mls, sealing } = await ready()
    const g = hexBytes(gid)
    const facts = await groupFacts(o.db, gid)
    const secrets = read(mls.exports(g), SECRETS)
    const root = hexBytes(secrets.ephemeral)
    const windows = firstRatchets(gid, secrets.epoch, root, at, nowSecs())
    root.fill(0)
    const leaves = read(mls.members(g), LEAVES)
    const seen = o.seen.get(gid)
    const prevEpoch = facts?.meta.epoch
    if (calls.has(gid) && prevEpoch !== undefined && prevEpoch !== secrets.epoch) {
      const prev = (await readExports(o.db, sealing, gid)).find(e => e.epoch === prevEpoch)
      if (prev?.call.length) holdCallRoot(gid, prevEpoch, prev.call)
    }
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
        windows,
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
  // Calls: the current epoch's call root is kept with the group; while a call watches a group,
  // the root of an epoch that ends stays in memory for FRAME_KEY_GRACE_MS, never stored.
  const calls = new Set<string>()
  const heldRoots = new Map<string, Map<number, { root: Uint8Array; until: number }>>()
  const nowMs = () => (deps.now ? deps.now() : time().now())
  const holdCallRoot = (gid: string, epoch: number, root: Uint8Array) => {
    const m = heldRoots.get(gid) ?? new Map<number, { root: Uint8Array; until: number }>()
    m.set(epoch, { root: root.slice(), until: nowMs() + FRAME_KEY_GRACE_MS })
    heldRoots.set(gid, m)
  }
  const heldOf = (gid: string) => {
    const m = heldRoots.get(gid)
    if (!m) return new Map<number, Uint8Array>()
    const t = nowMs()
    for (const [e, h] of m)
      if (h.until <= t) {
        h.root.fill(0)
        m.delete(e)
      }
    return new Map([...m].map(([e, h]) => [e, h.root]))
  }
  const callMethods = {
    // Starts or stops holding the call roots of `gid`'s ended epochs for the grace window.
    async callWatch(gid: string, on: boolean): Promise<void> {
      if (on) return void calls.add(gid)
      calls.delete(gid)
      for (const h of heldRoots.get(gid)?.values() ?? []) h.root.fill(0)
      heldRoots.delete(gid)
    },
    // The epochs of `gid` this device can make call keys for, with their device leaves.
    async callState(gid: string): Promise<CallEpochs | null> {
      const { o, mls } = await ready()
      const g = hexBytes(gid)
      let epoch: number
      let members: MemberLeaf[]
      try {
        epoch = read(mls.exports(g), SECRETS).epoch
        members = read(mls.members(g), LEAVES)
      } catch {
        return null
      }
      const names = new Map(members.map(m => [m.device_id, m.username]))
      const map = (await groupFacts(o.db, gid))?.leafMap ?? []
      const at = (e: number) =>
        e === epoch
          ? members.filter(m => m.kind === 'd').map(m => ({ leaf: m.index, username: m.username }))
          : map
              .filter(l => l.from <= e && (l.to === null || l.to >= e) && names.has(l.device))
              .map(l => ({ leaf: l.leaf, username: names.get(l.device) ?? '' }))
      const own = mls.ownLeaf(g)
      return {
        epoch,
        leaf: own ?? null,
        epochs: [epoch, ...heldOf(gid).keys()].map(e => ({ epoch: e, leaves: at(e) })),
      }
    },
    // Non-extractable AES-GCM keys of call `callId` (hex) in `scope`; null where this device
    // holds no root for the epoch.
    async callKeys(
      gid: string,
      scope: Scope,
      callId: string,
      asks: CallKeyAsk[]
    ): Promise<(CryptoKey | null)[]> {
      const { mls } = await ready()
      const cur = read(mls.exports(hexBytes(gid)), SECRETS)
      const past = heldOf(gid)
      const id = hexBytes(callId)
      return Promise.all(
        asks.map(async a => {
          const root = a.epoch === cur.epoch ? hexBytes(cur.call) : past.get(a.epoch)
          if (!root || a.modeSeq < 0 || a.modeSeq >= MODE_SEQ_LIMIT) return null
          const secret = callSecret(root, scope, id, a.modeSeq)
          const raw = frameKeyBytes(secret, a.leaf, a.source, a.instance)
          secret.fill(0)
          if (a.epoch === cur.epoch) root.fill(0)
          try {
            return await crypto.subtle.importKey('raw', raw, 'AES-GCM', false, [a.use])
          } finally {
            raw.fill(0)
          }
        })
      )
    },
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
  // The account identity key this device holds, opened.
  // The account key this device holds, of the profile's suite: a key of an older suite signs
  // nothing new.
  const heldKey = async () => {
    const { o, row, sealing } = await ready()
    const id = await readIdentity(o.db)
    if (!id || !profileKeyText(id.pub)) throw new Error(NO_IDENTITY)
    return { o, row, sealing, id, sk: await openIdentity(sealing, row.id, id) }
  }
  const raise = async (
    o: Opened,
    identitySeq: number,
    accountAt: number,
    backup?: { version: number; phrasePub: string }
  ) => {
    const m = await readMarks(o.db)
    const newer = backup && backup.version >= (m?.backupVersion ?? 0) ? backup : null
    const backupVersion = newer?.version ?? m?.backupVersion
    const phrasePub = newer?.phrasePub ?? m?.phrasePub
    await writeMarks(o.db, {
      v: 1,
      identitySeq: Math.max(identitySeq, m?.identitySeq ?? 0),
      accountAt: Math.max(accountAt, m?.accountAt ?? 0),
      ...(backupVersion !== undefined ? { backupVersion } : {}),
      ...(phrasePub !== undefined ? { phrasePub } : {}),
    })
  }
  // The items keys this device holds, newest first; empty without a backup.
  const itemsKeys = async (o: Opened, row: DeviceRow, sealing: CryptoKey) => {
    const b = await readBackup(o.db)
    return b ? { row: b, keys: await openBackup(sealing, row.id, b) } : null
  }
  // Every epoch this device kept, per group, as items in the backup's plaintext form.
  const keptRuns = async (o: Opened, sealing: CryptoKey) => {
    const out: EpochsItem[] = []
    for (const gid of await exportGroups(o.db)) {
      const kept = await readExports(o.db, sealing, gid)
      out.push(
        ...runsOf(
          gid,
          kept.map(e => ({ epoch: e.epoch, content: b64u(e.content), start: e.start, end: e.end }))
        )
      )
    }
    return out
  }
  // Keeps the epochs `items` carry, for groups this device has or will have; answers how many
  // it didn't have.
  const keepRuns = async (o: Opened, sealing: CryptoKey, items: readonly EpochsItem[]) => {
    let added = 0
    for (const it of items) {
      if (
        it.v !== 1 ||
        it.to - it.from + 1 !== it.epochs.length ||
        !/^[0-9a-f]{32}$/.test(it.group)
      )
        continue
      const exports = it.epochs.flatMap((e, i) => {
        const content = unb64u(e.s)
        return content && content.length === 32
          ? [
              {
                epoch: it.from + i,
                content,
                ephemeral: new Uint8Array(),
                call: new Uint8Array(),
                start: e.start,
                end: e.end,
              },
            ]
          : []
      })
      added += await addExports(o.db, sealing, it.group, exports)
      roots.delete(it.group)
    }
    return added
  }
  const trustHash = (rows: readonly TrustRecord[]) =>
    b64u(sha256(utf8(JSON.stringify(rows))).subarray(0, 16))
  const identityMethods = {
    // The account identity key this device holds, public half only.
    async identity(): Promise<{ pub: string; seq: number } | null> {
      const id = await readIdentity(opened().db)
      return id ? { pub: id.pub, seq: id.seq } : null
    },
    // The highest account values this device has seen for its own account.
    async marks(): Promise<Marks | null> {
      return readMarks(opened().db)
    },
    async noteMarks(identitySeq: number, accountAt: number): Promise<void> {
      await raise(opened(), identitySeq, accountAt)
    },
    // What this device trusts about other accounts.
    async trust(): Promise<TrustRecord[]> {
      return trustRows(await readTrust(opened().db))
    },
    async putTrust(r: TrustRecord): Promise<void> {
      await writeTrust(opened().db, trustRows([r]))
    },
    // Makes the first identity key of account `username`, held here until `keepIdentity`;
    // answers it with the account record it signs at `at` (server seconds).
    async newIdentity(username: string, at: number, approvedOnly = false) {
      const o = opened()
      o.fresh?.fill(0)
      const seed = crypto.getRandomValues(new Uint8Array(32))
      o.fresh = seed
      return {
        identity_pub: b64u(signaturePubOf(seed)),
        account: {
          approved_only: approvedOnly,
          at,
          sig: b64u(signWith(seed, accountBytes(username, approvedOnly, at))),
        },
      }
    },
    // Signs this device's own certificate with the key `newIdentity` made, as `seq`.
    async certifySelf(issuedAt: number, seq: number): Promise<Signed> {
      const { o, row } = await ready()
      if (!o.fresh) throw new Error(NO_IDENTITY)
      const bytes = certBytes(
        'd',
        row.username,
        row.id,
        keyBytes(row.signaturePub),
        keyBytes(row.historyPub),
        issuedAt,
        seq
      )
      return { issued_at: issuedAt, identity_seq: seq, sig: b64u(signWith(o.fresh, bytes)) }
    },
    // Signs this device's own certificate with the account key it holds, when that key is the
    // account's `pub` at `seq`; null otherwise.
    async certifyHeld(issuedAt: number, pub: string, seq: number): Promise<Signed | null> {
      const { o, row, sealing } = await ready()
      const id = await readIdentity(o.db)
      if (!id || id.pub !== pub || id.seq !== seq || !profileKeyText(id.pub)) return null
      const sk = await openIdentity(sealing, row.id, id)
      try {
        const bytes = certBytes(
          'd',
          row.username,
          row.id,
          keyBytes(row.signaturePub),
          keyBytes(row.historyPub),
          issuedAt,
          seq
        )
        return { issued_at: issuedAt, identity_seq: seq, sig: b64u(signWith(sk, bytes)) }
      } finally {
        sk.fill(0)
      }
    },
    // Hands the account over from `oldPub` to the key `newIdentity` made, as `newSeq`: the old
    // key's signature when this device holds it, and certificates of `devices` under the new key
    // issued at `issuedAt`.
    async rotateTo(
      username: string,
      oldPub: string,
      newSeq: number,
      issuedAt: number,
      devices: { id: string; signaturePub: string; historyPub: string }[]
    ) {
      const o = opened()
      if (!o.fresh) throw new Error(NO_IDENTITY)
      const fresh = o.fresh
      const newKey = signaturePubOf(fresh)
      const id = o.row && o.sealing ? await readIdentity(o.db) : null
      let sig: string | undefined
      if (id && o.row && o.sealing && id.pub === oldPub && profileKeyText(oldPub)) {
        const sk = await openIdentity(o.sealing, o.row.id, id)
        sig = b64u(signWith(sk, rotateBytes(username, keyBytes(oldPub), newKey, newSeq)))
        sk.fill(0)
      }
      const certs = devices
        .filter(d => profileKeyText(d.signaturePub))
        .map(d => ({
          device_id: d.id,
          cert: {
            issued_at: issuedAt,
            identity_seq: newSeq,
            sig: b64u(
              signWith(
                fresh,
                certBytes(
                  'd',
                  username,
                  d.id,
                  keyBytes(d.signaturePub),
                  keyBytes(d.historyPub),
                  issuedAt,
                  newSeq
                )
              )
            ),
          },
        }))
      return { rotation: { old_pub: oldPub, ...(sig ? { sig } : {}) }, certs }
    },
    // The account record saying whether only approved devices may read, signed at `at` by the
    // key this device holds.
    async signAccount(approvedOnly: boolean, at: number) {
      const { row, sk } = await heldKey()
      try {
        return {
          approved_only: approvedOnly,
          at,
          sig: b64u(signWith(sk, accountBytes(row.username, approvedOnly, at))),
        }
      } finally {
        sk.fill(0)
      }
    },
    // Keeps the key `newIdentity` made, which the server took as `seq`.
    async keepIdentity(seq: number): Promise<void> {
      const { o, row, sealing } = await ready()
      if (!o.fresh) throw new Error(NO_IDENTITY)
      const pub = b64u(signaturePubOf(o.fresh))
      await writeIdentity(o.db, await sealIdentity(sealing, row.id, pub, seq, o.fresh))
      o.fresh.fill(0)
      o.fresh = null
      await raise(o, seq, 0)
    },
    async dropIdentity(): Promise<void> {
      const o = opened()
      o.fresh?.fill(0)
      o.fresh = null
    },
    // The identity key's record revoking device `deviceId` at `at` (server seconds).
    async signRevoke(deviceId: string, at: number): Promise<{ at: number; sig: string }> {
      const { row, sk } = await heldKey()
      try {
        return { at, sig: b64u(signWith(sk, revokeBytes(row.username, deviceId, at))) }
      } finally {
        sk.fill(0)
      }
    },
    // The key backup this device holds: the newest header version it knows and the key that
    // header is sealed to; null without one.
    async backup(): Promise<{ version: number; phrasePub: string; itemsVersion: number } | null> {
      const b = await readBackup(opened().db)
      return b
        ? {
            version: b.version,
            phrasePub: b.phrasePub,
            itemsVersion: Math.max(0, ...b.keys.map(k => k.version)),
          }
        : null
    },
    // Seals a new backup header for `username` as `version` to the phrase key `phrasePub`, with
    // a new items key of that version besides every older one, and signs the phrase key with
    // the account key. The new items key is held until `keepBackup`.
    async sealBackup(
      username: string,
      version: number,
      phrasePub: string
    ): Promise<{ pubs_sig: string; header: string }> {
      const { o, row, sealing, id, sk } = await heldKey()
      try {
        const have = (await itemsKeys(o, row, sealing))?.keys ?? []
        const keys = [
          { version, key: crypto.getRandomValues(new Uint8Array(32)) },
          ...have.filter(k => k.version < version),
        ]
        const pub = keyBytes(phrasePub)
        const plain = utf8(
          JSON.stringify({
            v: 1,
            identity_sk: b64u(sk),
            identity_seq: id.seq,
            items_keys: keys.map(k => ({ version: k.version, key: b64u(k.key) })),
          })
        )
        const info = (await deps.wasm(base)).backupHeaderInfo(username, version)
        const header = unrefused(hpkeSeal(pub, info, new Uint8Array(), plain))
        plain.fill(0)
        o.freshItems?.forEach(k => k.key.fill(0))
        o.freshItems = keys
        return {
          pubs_sig: b64u(signWith(sk, backupPubsBytes(username, version, pub))),
          header: b64u(header),
        }
      } finally {
        sk.fill(0)
      }
    },
    // Opens header `header` of `username`'s backup `version` with the phrase key's seed. Its
    // account key is held as `newIdentity` holds one, and its items keys until `keepBackup`;
    // null when it doesn't open or doesn't read as a header.
    async openHeader(
      username: string,
      version: number,
      phraseSeed: string,
      header: string
    ): Promise<{ identityPub: string; identitySeq: number } | null> {
      const o = opened()
      const seed = unb64u(phraseSeed)
      const sealed = unb64u(header)
      if (!seed || seed.length !== 32 || !sealed) return null
      const info = (await deps.wasm(base)).backupHeaderInfo(username, version)
      const key = decapsulator(KEY_SUITE, seed)
      seed.fill(0)
      let got: Uint8Array | { refused: Refusal }
      try {
        got = hpkeOpen(key, info, new Uint8Array(), sealed)
      } finally {
        key.free()
      }
      if (isRefused(got)) return null
      const plain = got
      const parsed = parseJson(new TextDecoder().decode(plain), HEADER)
      plain.fill(0)
      if (!parsed.ok || parsed.value.v !== 1) return null
      const h = parsed.value
      const sk = unb64u(h.identity_sk)
      const keys = h.items_keys.flatMap(k => {
        const key = unb64u(k.key)
        return key && key.length === 32 && k.version > 0 && k.version <= version
          ? [{ version: k.version, key }]
          : []
      })
      if (!sk || sk.length !== 32 || !keys.some(k => k.version === version)) return null
      o.fresh?.fill(0)
      o.fresh = sk
      o.freshItems?.forEach(k => k.key.fill(0))
      o.freshItems = keys.sort((a, b) => b.version - a.version)
      return { identityPub: b64u(signaturePubOf(sk)), identitySeq: h.identity_seq }
    },
    // Keeps the items keys `sealBackup` or `openHeader` held, for header `version` sealed to
    // `phrasePub`, with every items key this device had.
    async keepBackup(version: number, phrasePub: string): Promise<void> {
      const { o, row, sealing } = await ready()
      if (!o.freshItems) throw new Error(NO_IDENTITY)
      const have = (await itemsKeys(o, row, sealing))?.keys ?? []
      const keys = new Map(have.map(k => [k.version, k.key]))
      for (const k of o.freshItems) keys.set(k.version, k.key)
      await writeBackup(
        o.db,
        await sealBackupRow(
          sealing,
          row.id,
          version,
          phrasePub,
          [...keys].map(([v, key]) => ({ version: v, key }))
        )
      )
      o.freshItems.forEach(k => k.key.fill(0))
      o.freshItems = null
      await raise(o, 0, 0, { version, phrasePub })
    },
    async dropBackup(): Promise<void> {
      const o = opened()
      o.freshItems?.forEach(k => k.key.fill(0))
      o.freshItems = null
    },
    // What to back up from this device: each group's epochs since the last upload, as whole
    // items, and the trust store when it changed; all sealed under the newest items key.
    async backupItems(username: string): Promise<{ items: ItemUpload[]; upto: Uploaded } | null> {
      const { o, row, sealing } = await ready()
      const held = await itemsKeys(o, row, sealing)
      const newest = held?.keys[0]
      if (!held || !newest) return null
      const done = (await readUploaded(o.db)) ?? { v: 1, groups: {}, trust: '' }
      const upto: Uploaded = { groups: { ...done.groups }, trust: done.trust }
      const items: ItemUpload[] = []
      const wasm = await deps.wasm(base)
      const seal = async (kind: ItemKind, item: string, plain: unknown) => {
        const key = wasm.backupItemKey(newest.key, username, kind, item, newest.version)
        const nonce = crypto.getRandomValues(new Uint8Array(12))
        items.push({
          kind,
          item,
          version: newest.version,
          data: b64u(wasm.sealBackupItem(key, utf8(JSON.stringify(plain)), nonce)),
        })
        key.fill(0)
      }
      for (const run of await keptRuns(o, sealing)) {
        const at = upto.groups[run.group] ?? { sent: -1, ended: -1 }
        const ends =
          at.ended < at.sent &&
          run.from <= at.sent &&
          at.sent <= run.to &&
          run.epochs[at.sent - run.from]?.end !== null
        if (run.to <= at.sent && !ends) continue
        await seal('epochs', itemName(run.group, run.from), run)
        const ended = run.epochs.findLastIndex(e => e.end !== null)
        upto.groups[run.group] = {
          sent: Math.max(at.sent, run.to),
          ended: Math.max(at.ended, ended >= 0 ? run.from + ended : -1),
        }
      }
      const trust = trustRows(await readTrust(o.db))
      const hash = trustHash(trust)
      if (hash !== done.trust) {
        await seal('trust', TRUST_ITEM, { v: 1, trust })
        upto.trust = hash
      }
      newest.key.fill(0)
      return { items, upto }
    },
    async backupDone(upto: Uploaded): Promise<void> {
      await writeUploaded(opened().db, { v: 1, groups: upto.groups, trust: upto.trust })
    },
    // Opens backup items with the items key of their version and keeps the epochs and trust
    // they carry.
    async restoreItems(username: string, items: ItemDown[]): Promise<Restored> {
      const { o, row, sealing } = await ready()
      const wasm = await deps.wasm(base)
      const held = await itemsKeys(o, row, sealing)
      if (!held) return { epochs: 0, failed: items.length }
      let epochs = 0
      let failed = 0
      for (const it of items) {
        const k = held.keys.find(x => x.version === it.version)
        const kind = it.kind === 'trust' ? 'trust' : it.kind === 'epochs' ? 'epochs' : null
        const data = unb64u(it.data)
        if (!k || !kind || !data) {
          failed++
          continue
        }
        const key = wasm.backupItemKey(k.key, username, kind, it.item, it.version)
        const plain = wasm.openBackupItem(key, data) ?? null
        key.fill(0)
        if (!plain) {
          failed++
          continue
        }
        const text = new TextDecoder().decode(plain)
        if (kind === 'epochs') {
          const run = parseJson(text, EPOCHS)
          if (!run.ok || itemName(run.value.group, run.value.from) !== it.item) failed++
          else epochs += await keepRuns(o, sealing, [run.value])
          continue
        }
        const t = parseJson(text, obj({ v: int(), trust: arr(anything, { max: 10_000 }) }))
        if (!t.ok) {
          failed++
          continue
        }
        const local = new Map(trustRows(await readTrust(o.db)).map(r => [r.username, r]))
        await writeTrust(
          o.db,
          trustRows(t.value.trust).map(r => {
            const have = local.get(r.username)
            return have ? merge(have, r) : r
          })
        )
      }
      held.keys.forEach(k => k.key.fill(0))
      return { epochs, failed }
    },
    // The sealed part of a keys file, under `key` (made from the file's password on the page):
    // every epoch this device kept, its trust store and, with `identity`, the account's key.
    // Window keys of disappearing messages never go in.
    async sealKeys(
      key: CryptoKey,
      iv: Uint8Array,
      aad: Uint8Array,
      identity: boolean
    ): Promise<Uint8Array> {
      const { o, row, sealing } = await ready()
      const id = identity ? await readIdentity(o.db) : null
      if (identity && !id) throw new Error(NO_IDENTITY)
      const sk = id ? await openIdentity(sealing, row.id, id) : null
      const plain = utf8(
        JSON.stringify({
          v: 1,
          username: row.username,
          epochs: await keptRuns(o, sealing),
          trust: trustRows(await readTrust(o.db)),
          ...(sk && id ? { identity_sk: b64u(sk), identity_seq: id.seq } : {}),
        })
      )
      sk?.fill(0)
      try {
        return await sealBox(key, iv, aad, plain)
      } finally {
        plain.fill(0)
      }
    },
    // Opens a keys file sealed under `key` and merges it into this device: the epochs it lacks,
    // the trust records, and the account's key only when it is the account's current one
    // (`identityPub` at `identitySeq`) and no older than this device has seen.
    async openKeys(
      key: CryptoKey,
      iv: Uint8Array,
      aad: Uint8Array,
      ct: Uint8Array,
      account: { identityPub: string | null; identitySeq: number }
    ): Promise<KeysImported | 'wrong' | 'damaged' | 'other_account'> {
      const { o, row, sealing } = await ready()
      const plain = await openBox(key, iv, aad, ct)
      if (!plain) return 'wrong'
      const parsed = parseJson(new TextDecoder().decode(plain), KEYS)
      plain.fill(0)
      if (!parsed.ok || parsed.value.v !== 1) return 'damaged'
      const p = parsed.value
      if (p.username !== row.username) return 'other_account'
      const runs = p.epochs.flatMap(r => {
        const run = EPOCHS.parse(r)
        return run.ok ? [run.value] : []
      })
      const epochs = await keepRuns(o, sealing, runs)
      const records = trustRows(p.trust)
      const local = new Map(trustRows(await readTrust(o.db)).map(r => [r.username, r]))
      await writeTrust(
        o.db,
        records.map(r => {
          const have = local.get(r.username)
          return have ? merge(have, r) : r
        })
      )
      const sk = p.identity_sk === undefined ? null : unb64u(p.identity_sk)
      const seq = p.identity_seq
      if (!sk || sk.length !== 32 || seq === undefined)
        return { epochs, trust: records.length, identity: 'none' }
      const pub = b64u(signaturePubOf(sk))
      const held = await readIdentity(o.db)
      const marks = await readMarks(o.db)
      const current =
        pub === account.identityPub &&
        seq === account.identitySeq &&
        seq >= (marks?.identitySeq ?? 0) &&
        held?.pub !== pub
      if (current) {
        await writeIdentity(o.db, await sealIdentity(sealing, row.id, pub, seq, sk))
        await raise(o, seq, 0)
      }
      sk.fill(0)
      return { epochs, trust: records.length, identity: current ? 'imported' : 'kept' }
    },
    // Forgets the keys of epochs that ended before `at` (server seconds): messages of those
    // epochs no longer open here. Answers how many epochs went.
    async forgetBefore(at: number): Promise<number> {
      const o = opened()
      const n = await forgetExports(o.db, at)
      roots.clear()
      return n
    },
    // This pending device's request to be approved, made once and kept until a bundle opens.
    async ask(): Promise<Ask> {
      const { o, row, sealing } = await ready()
      const have = await readAsk(o.db)
      if (have) return { code: b64u(await openAsk(sealing, row.id, have)) }
      const code = crypto.getRandomValues(new Uint8Array(16))
      await writeAsk(o.db, await sealAsk(sealing, row.id, code))
      return { code: b64u(code) }
    },
    // On an approved device: certifies the scanned pending device and seals this device's
    // account secrets to its history key, with its code, for `POST .../approve`.
    async sealApproval(d: Scanned, issuedAt: number): Promise<{ cert: Signed; secrets: string }> {
      const { o, row, sealing, id, sk } = await heldKey()
      try {
        const held = await itemsKeys(o, row, sealing)
        const history: EpochsItem[] = []
        if (!held) {
          let size = 0
          const runs = (await keptRuns(o, sealing)).sort(
            (a, b) => (b.epochs.at(-1)?.start ?? 0) - (a.epochs.at(-1)?.start ?? 0)
          )
          for (const r of runs) {
            size += JSON.stringify(r).length
            if (size > HISTORY_MAX) break
            history.push(r)
          }
        }
        const sigPub = keyBytes(d.signaturePub)
        const historyPub = keyBytes(d.historyPub)
        const cert = certBytes('d', row.username, d.deviceId, sigPub, historyPub, issuedAt, id.seq)
        const bundle = utf8(
          JSON.stringify({
            v: 1,
            code: d.code,
            identity_sk: b64u(sk),
            identity_seq: id.seq,
            items_keys: (held?.keys ?? []).map(k => ({ version: k.version, key: b64u(k.key) })),
            backup_version: held?.row.version ?? null,
            phrase_pub: held?.row.phrasePub ?? null,
            trust: trustRows(await readTrust(opened().db)),
            ...(history.length ? { history } : {}),
          })
        )
        held?.keys.forEach(k => k.key.fill(0))
        const wasm = await deps.wasm(base)
        const info = wasm.approveInfo(row.username, d.deviceId, sigPub)
        const sealed = hpkeSeal(historyPub, info, new Uint8Array(), bundle)
        bundle.fill(0)
        return {
          cert: { issued_at: issuedAt, identity_seq: id.seq, sig: b64u(signWith(sk, cert)) },
          secrets: b64u(unrefused(sealed)),
        }
      } finally {
        sk.fill(0)
      }
    },
    // On the pending device: opens the bundle an approving device left. It installs the identity
    // key only when the code is the one this device showed and the key is the account's
    // `identityPub` at `identitySeq`.
    async openApproval(
      secrets: string,
      identityPub: string,
      identitySeq: number
    ): Promise<Received> {
      const { o, row, sealing } = await ready()
      const have = await readAsk(o.db)
      const sealed = unb64u(secrets)
      if (!have || !sealed) return 'bad_code'
      const code = await openAsk(sealing, row.id, have)
      const wasm = await deps.wasm(base)
      const s = await openDevice(sealing, row)
      s.secret.fill(0)
      const key = decapsulator(KEY_SUITE, s.history)
      s.history.fill(0)
      let got: Uint8Array | { refused: Refusal }
      try {
        const info = wasm.approveInfo(row.username, row.id, keyBytes(row.signaturePub))
        got = hpkeOpen(key, info, new Uint8Array(), sealed)
      } finally {
        key.free()
      }
      if (isRefused(got)) return 'bad_code'
      const plain = got
      const parsed = parseJson(new TextDecoder().decode(plain), BUNDLE)
      plain.fill(0)
      if (!parsed.ok || parsed.value.v !== 1) return 'bad_code'
      const b = parsed.value
      const sent = unb64u(b.code)
      const sk = unb64u(b.identity_sk)
      if (!sent || !sameBytes(sent, code) || !sk || sk.length !== 32) return 'bad_code'
      if (b64u(signaturePubOf(sk)) !== identityPub || b.identity_seq !== identitySeq) {
        sk.fill(0)
        return 'bad_code'
      }
      await writeIdentity(o.db, await sealIdentity(sealing, row.id, identityPub, identitySeq, sk))
      sk.fill(0)
      const local = new Map(trustRows(await readTrust(o.db)).map(r => [r.username, r]))
      await writeTrust(
        o.db,
        trustRows(b.trust ?? []).map(r => {
          const have = local.get(r.username)
          return have ? merge(have, r) : r
        })
      )
      const items = b.items_keys.flatMap(k => {
        const key = unb64u(k.key)
        return key && key.length === 32 ? [{ version: k.version, key }] : []
      })
      const backup =
        b.backup_version !== null && b.phrase_pub !== null && items.length
          ? { version: b.backup_version, phrasePub: b.phrase_pub }
          : undefined
      if (backup) {
        await writeBackup(
          o.db,
          await sealBackupRow(sealing, row.id, backup.version, backup.phrasePub, items)
        )
      }
      items.forEach(k => k.key.fill(0))
      const history = (b.history ?? []).flatMap(h => {
        const p = EPOCHS.parse(h)
        return p.ok ? [p.value] : []
      })
      await keepRuns(o, sealing, history)
      await writeAsk(o.db, null)
      await raise(o, identitySeq, 0, backup)
      return 'installed'
    },
  }
  const methods = {
    // Opens the account's storage, with the encryption module under `from`. A shared computer's
    // device opens only with a session: without one its keys are wiped. The modules load first,
    // so every key this engine makes or checks has them.
    async start(scope: string, session: boolean, from?: string): Promise<DeviceInfo | null> {
      if (from) base = from
      await deps.wasm(base)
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
        fresh: null,
        freshItems: null,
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
          historyPub: b64u(kemPubOf(history)),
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
    // Whether this storage holds a device made before the profile's keys became hybrid: its
    // signature key is a bare Ed25519 key. A new device succeeds it.
    async older(): Promise<boolean> {
      const row = opened().row
      return !!row && unb64u(row.signaturePub)?.length === 32
    },
    // Drops what the older device of this storage kept as itself (its groups' MLS states, the
    // account key, its backup keys and approval code), keeping the epochs it read so they still
    // open. The device that succeeds it is made next.
    async retire(): Promise<void> {
      const o = opened()
      o.mls?.free()
      o.mls = null
      o.seen.clear()
      roots.clear()
      await forgetOwnState(o.db)
    },
    async sign(input: Uint8Array): Promise<Uint8Array> {
      const { mls } = await ready()
      return mls.sign(input)
    },
    // Seals `inner` for `scope` in group `gid` at its current epoch, signed by this device's
    // leaf: a new message, or with `about` an edit, reaction, vote or poll close of message
    // `about.target`. Null when it doesn't fit or the device holds no leaf there.
    async sealContent(
      gid: string,
      scope: Scope,
      inner: Inner,
      about: { row: Row; target: number } = { row: 1, target: 0 }
    ): Promise<SealedContent | null> {
      const { o, mls, sealing } = await ready()
      const g = hexBytes(gid)
      const leaf = mls.ownLeaf(g)
      if (leaf === undefined) return null
      const secrets = read(mls.exports(g), SECRETS)
      const timer = inner.exp
      let root: Uint8Array | null = null
      let window = 0
      if (timer === 0) root = hexBytes(secrets.content)
      else if (isTimer(timer)) {
        const r = (await ratchets(o, sealing, gid)).find(
          x => x.epoch === secrets.epoch && x.timer === timer
        )
        window = r ? windowNow(r, nowSecs()) : 0
        root = r ? keyOf(r, window) : null
      }
      if (!root) return null
      const f: AadFields = {
        group: gid,
        epoch: secrets.epoch,
        leaf,
        timer,
        window,
        row: about.row,
        scope,
        threadRoot: 0,
        target: about.target,
      }
      const out = sealEnvelope(await deps.wasm(base), mls, root, f, inner)
      root.fill(0)
      return out ? { ...out, epoch: secrets.epoch } : null
    },
    // Opens a stored message with the content secret this device kept for its epoch.
    async openContent(
      f: AadFields,
      env: string,
      frank: string,
      signer: { pub: Uint8Array; username: string; device: string }
    ): Promise<OpenedContent | { ok: false; reason: 'missing_epoch' }> {
      const { o, sealing } = await ready()
      if (f.timer !== 0) {
        const r = (await ratchets(o, sealing, f.group)).find(
          x => x.epoch === f.epoch && x.timer === f.timer
        )
        const key = r ? keyOf(r, f.window) : null
        if (!key) return { ok: false, reason: 'missing_epoch' }
        const out = openEnvelope(await deps.wasm(base), key, env, f, frank, signer)
        key.fill(0)
        return out
      }
      const root = await contentRoot(o, sealing, f.group, f.epoch)
      if (!root) return { ok: false, reason: 'missing_epoch' }
      return openEnvelope(await deps.wasm(base), root, env, f, frank, signer)
    },
    // Deletes the window keys whose time is up, by this device's clock. Answers how many
    // groups still keep some.
    async sweepWindows(): Promise<number> {
      const { o, sealing } = await ready()
      let kept = 0
      for (const gid of await windowGroups(o.db)) {
        if ((await ratchets(o, sealing, gid)).length) kept++
      }
      return kept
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
      o.fresh?.fill(0)
      o.freshItems?.forEach(k => k.key.fill(0))
      o.db.close()
      at = null
      await deps.wipe(o.scope)
    },
    // Wipes the device's keys and storage, and opens the storage again empty.
    async reset(): Promise<void> {
      const scope = opened().scope
      await methods.forget()
      await methods.start(scope, true)
    },
    ...groupMethods,
    ...identityMethods,
    ...callMethods,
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
