// The device's encryption in the worker of the tab that owns it: the encryption module's device
// (its storage, keys, groups and content) over this browser's IndexedDB and WebCrypto, answering
// the calls the page sends through `mls_client.ts`. Raw key bytes stay in the module.
import { cryptoModule, ready as cryptoReady } from '../crypto/load'
import { time } from '../platform/time'
import { bool, choice, obj, opt, parseJson, str, type Schema } from '../schema'
import { unhex, utf8 } from './bytes'
import {
  hostClock,
  hostNet,
  hostStore,
  hostVault,
  noPage,
  readJson,
  tag,
  untag,
  type PageLink,
} from './device_host'
import {
  parseInner,
  type AadFields,
  type Inner,
  type Opened as OpenedContent,
  type Row,
  type Scope,
} from './envelope'
import type { CallEpochs, CallKeyAsk } from './frame_keys'
import { openBox, sealBox, type KeysImported } from './keys_payload'
import type { ItemKind } from './backup_keys'
import type { Pad } from './notices'
import { openStore, wipe, type E2eeDb, type GroupMeta, type LocalKeys, type Marks } from './storage'
import type {
  Device,
  DeviceCert,
  Directory,
  EncryptionApplication,
  EncryptionApplicationKeys,
  EncryptionChat,
  ReAuthBody,
} from '../api/gen'
import type { ApproveQr, Approved, Checked, OwnDevices, Revoked, Setup } from './devices'
import type { SyncMe, SyncSite } from './sync'
import type { Observed, TrustEdit, TrustRecord } from './trust'
import { e2eeModule, loadE2ee, type E2eeDevice, type E2eeWasm, type MlsDevice } from './wasm'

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
export interface MemberLeaf {
  index: number
  kind: 'd' | 'g' | 'c'
  username: string
  device_id: string
  signature_pub: string
}

// What a commit changes, as the encryption module reads it.
export interface StagedCommit {
  epoch: number
  added: Omit<MemberLeaf, 'index'>[]
  updated: MemberLeaf[]
  removed: number[]
  committer: number | null
  path: boolean
  by_value: string[]
  refs: string[]
  removes_by_value: number[]
}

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

const hexBytes = (h: string) => {
  const b = unhex(h)
  if (!b) throw new Error('Invalid group message')
  return b
}

const read = <T>(text: string, schema: Schema<T>): T => {
  const out = parseJson(text, schema)
  if (!out.ok) throw new Error('Invalid group message')
  return out.value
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
  // The device's own clock, in ms, and a wait it ends.
  now?: () => number
  wait?: (ms: number) => Promise<void>
  // The page that owns the device: its requests and where the device's news goes.
  page?: PageLink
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

interface At {
  scope: string
  dev: E2eeDevice
  store: ReturnType<typeof hostStore>
}

const OPENED_ANSWER = obj({
  ok: bool,
  application: opt(str({ min: 1 })),
  reason: opt(
    choice('sender', 'group', 'epoch', 'decrypt', 'signature', 'frank', 'timer', 'missing_epoch')
  ),
})

export function engine(deps: EngineDeps = webEngineDeps()) {
  let at: At | null = null
  // Where the encryption module is served; `start` names it (the worker has no page to ask).
  let base = ''
  const now = () => (deps.now ? deps.now() : time().now())
  const wait = (ms: number) =>
    deps.wait ? deps.wait(ms) : new Promise<void>(done => time().after(ms, done))
  const opened = () => {
    if (!at) throw new Error('Encryption storage is not open')
    return at
  }
  // One call of the module's device: arguments and answer as JSON, bytes tagged.
  const call = async <T>(method: string, ...args: unknown[]): Promise<T> =>
    untag(readJson(await opened().dev.call(method, JSON.stringify(tag(args))))) as T
  const methods = {
    // Opens the account's storage, with the encryption module under `from`. A shared computer's
    // device opens only with a session: without one its keys are wiped.
    async start(scope: string, session: boolean, from?: string): Promise<DeviceInfo | null> {
      if (from) base = from
      const wasm = await deps.wasm(base)
      if (at?.scope === scope) return methods.device()
      const db: E2eeDb = await deps.open(scope)
      const store = hostStore(
        db,
        () => deps.open(scope),
        () => deps.wipe(scope)
      )
      const dev = await wasm.E2eeDevice.start(
        store,
        hostVault(store, deps.keys),
        hostNet(deps.page ?? noPage),
        hostClock(now, wait),
        session
      )
      at = { scope, dev, store }
      return methods.device()
    },
    unlock: (share: string) => call<boolean>('unlock', share),
    device: () => call<DeviceInfo | null>('device'),
    newDevice: (username: string, shared: boolean, share?: string) =>
      call<DeviceInfo>('newDevice', username, shared, share ?? null),
    older: () => call<boolean>('older'),
    retire: () => call<void>('retire'),
    sign: (input: Uint8Array) => call<Uint8Array>('sign', input),
    keyPackages: (n: number, lastResort: boolean, nowSecs: number, days: number) =>
      call<string[]>('keyPackages', n, lastResort, nowSecs, days),
    groups: () => call<GroupMeta[]>('groups'),
    create: (gid: string, ext: string, dsPub: string) =>
      call<{ groupInfo: string; tree: string }>('create', gid, ext, dsPub),
    keep: (gid: string, at: number, after: number) => call<number>('keep', gid, at, after),
    stage: (gid: string, msg: string) => call<StageOut>('stage', gid, msg),
    merge: (gid: string, at: number, after: number) => call<number>('merge', gid, at, after),
    discard: (gid: string) => call<void>('discard', gid),
    commit: (gid: string, refs: string[], path: boolean) =>
      call<OwnCommit>('commit', gid, refs, path),
    confirm: (gid: string, at: number, after: number) => call<number>('confirm', gid, at, after),
    joinWelcome: (welcome: string, tree: Uint8Array) => call<Joined>('joinWelcome', welcome, tree),
    externalJoin: (gid: string, groupInfo: string, tree: string) =>
      call<OwnCommit>('externalJoin', gid, groupInfo, tree),
    members: (gid: string) => call<MemberLeaf[]>('members', gid),
    binding: (gid: string) => call<{ ext: string; externalSenders: string[] }>('binding', gid),
    noteSeen: (gid: string, epoch: number, id: number) => call<void>('noteSeen', gid, epoch, id),
    drop: (gid: string) => call<void>('drop', gid),
    identity: () => call<{ pub: string; seq: number } | null>('identity'),
    marks: () => call<Marks | null>('marks'),
    noteMarks: (identitySeq: number, accountAt: number) =>
      call<void>('noteMarks', identitySeq, accountAt),
    trust: () => call<TrustRecord[]>('trust'),
    putTrust: (r: TrustRecord) => call<void>('putTrust', r),
    trustSee: (username: string, dir: Directory) =>
      call<{ event: Observed; record: TrustRecord | null }>('trustSee', username, dir),
    trustEdit: (username: string, edit: TrustEdit) =>
      call<TrustRecord | null>('trustEdit', username, edit),
    // Sets this device up for `username` after sign-in: binding the keys it holds, or registering
    // new ones. The account's first device makes the account's key, which needs `reauth`.
    setUp: (
      username: string,
      shared: boolean,
      label: string,
      limits: SyncSite['limits'],
      reauth: ReAuthBody | null
    ) => call<Setup>('setUp', username, shared, label, limits, reauth),
    // The approval code text as a device approval code reads, or null.
    readQr: (text: string) => call<ApproveQr | null>('readQr', text),
    // The code this pending device shows for another device of `username` to approve it.
    askQr: (username: string) => call<string | null>('askQr', username),
    checkScan: (username: string, q: ApproveQr) => call<Checked>('checkScan', username, q),
    approveByQr: (username: string, q: ApproveQr) => call<Approved>('approveByQr', username, q),
    receiveApproval: (username: string, deviceId: string) =>
      call<Received>('receiveApproval', username, deviceId),
    revokeOther: (id: string, reason: 'lost' | 'retired', reauth: ReAuthBody | null) =>
      call<Revoked>('revokeOther', id, reason, reauth),
    makeNewKey: (username: string, reauth: ReAuthBody) =>
      call<number>('makeNewKey', username, reauth),
    setApprovedOnly: (on: boolean) => call<void>('setApprovedOnly', on),
    ownDevices: (username: string) => call<OwnDevices>('ownDevices', username),
    // Whether `dev`'s certificate verifies under the account key `aek` of `username`.
    certified: (username: string, dev: Device, aek: string) =>
      call<boolean>('certified', username, dev, aek),
    // The group sync of this device, which tells the page its news.
    syncStart: (me: SyncMe, site: SyncSite) => call<void>('syncStart', me, site),
    syncSite: (site: SyncSite) => call<void>('syncSite', site),
    syncStop: () => call<void>('syncStop'),
    onHandshake: (ev: unknown) => call<void>('onHandshake', ev),
    onCommitRequest: (ev: unknown) => call<boolean>('onCommitRequest', ev),
    onCreateRequest: (ev: unknown) => call<boolean>('onCreateRequest', ev),
    onWelcome: (ev: unknown) => call<void>('onWelcome', ev),
    onKeyPackagesLow: (ev: unknown) => call<void>('onKeyPackagesLow', ev),
    directoryChanged: (username: string) => call<void>('directoryChanged', username),
    // Tops the KeyPackages up, reads every group's log and the Welcomes, and renews keys due.
    catchUp: () => call<void>('catchUp'),
    upkeep: () => call<void>('upkeep'),
    rotateNow: (gid: string) => call<void>('rotateNow', gid),
    // Seals `inner` for `scope` in group `gid` at its current epoch, signed by this device's
    // leaf: a new message, or with `about` an edit, reaction, vote or poll close of message
    // `about.target`. Null when it doesn't fit or the device holds no leaf there.
    sealContent: (
      gid: string,
      scope: Scope,
      inner: Inner,
      about: { row: Row; target: number } = { row: 1, target: 0 }
    ) => call<SealedContent | null>('sealContent', gid, scope, JSON.stringify(inner), about),
    // Opens a stored message with the secret this device kept for its epoch.
    async openContent(
      f: AadFields,
      env: string,
      frank: string,
      signer: { pub: Uint8Array; username: string; device: string }
    ): Promise<OpenedContent | { ok: false; reason: 'missing_epoch' }> {
      const out = await call<{
        ok: boolean
        reason?: string
        raw?: Uint8Array
        sig?: Uint8Array
        aad?: Uint8Array
      }>('openContent', f, env, frank, signer.pub, signer.username, signer.device)
      const head = OPENED_ANSWER.parse(out)
      if (!head.ok) throw new Error('Invalid group message')
      const reason = head.value.reason ?? 'decrypt'
      if (!out.raw || !out.sig || !out.aad) {
        if (reason === 'missing_epoch') return { ok: false, reason }
        return { ok: false, reason: reason === 'sender' ? 'decrypt' : reason }
      }
      const inner = parseInner(out.raw)
      if (!inner) return { ok: false, reason: 'decrypt' }
      const signed = { inner, raw: out.raw, sig: out.sig, aad: out.aad }
      if (!head.value.ok) return { ok: false, reason: 'sender', ...signed }
      const { application } = head.value
      return { ok: true, ...signed, ...(application && { application }) }
    },
    sweepWindows: () => call<number>('sweepWindows'),
    newIdentity: (username: string, at: number, approvedOnly = false) =>
      call<{
        identity_pub: string
        account: { approved_only: boolean; at: number; sig: string }
      }>('newIdentity', username, at, approvedOnly),
    certifyApplication: (
      keys: EncryptionApplicationKeys,
      app: EncryptionApplication,
      seq: number,
      groups: EncryptionChat[]
    ) => call<DeviceCert>('certifyApplication', keys, app, seq, groups),
    certifySelf: (issuedAt: number, seq: number) => call<Signed>('certifySelf', issuedAt, seq),
    certifyHeld: (issuedAt: number, pub: string, seq: number) =>
      call<Signed | null>('certifyHeld', issuedAt, pub, seq),
    rotateTo: (
      username: string,
      oldPub: string,
      newSeq: number,
      issuedAt: number,
      devices: { id: string; signaturePub: string; historyPub: string }[]
    ) =>
      call<{
        rotation: { old_pub: string; sig?: string }
        certs: { device_id: string; cert: Signed }[]
      }>('rotateTo', username, oldPub, newSeq, issuedAt, devices),
    signAccount: (approvedOnly: boolean, at: number) =>
      call<{ approved_only: boolean; at: number; sig: string }>('signAccount', approvedOnly, at),
    newLetterKey: () => call<{ public: string; version: number; data: string }>('newLetterKey'),
    signLetterKey: (binding: Uint8Array) => call<[string, string]>('signLetterKey', binding),
    openLetter: (
      item: { public: string; version: number; data: string },
      recipient: string,
      object: string,
      wrap: Uint8Array
    ) => call<string | null>('openLetter', item, recipient, object, wrap),
    keepIdentity: (seq: number) => call<void>('keepIdentity', seq),
    dropIdentity: () => call<void>('dropIdentity'),
    signRevoke: (deviceId: string, at: number) =>
      call<{ at: number; sig: string }>('signRevoke', deviceId, at),
    backup: () =>
      call<{ version: number; phrasePub: string; itemsVersion: number } | null>('backup'),
    sealBackup: (username: string, version: number, phrasePub: string) =>
      call<{ pubs_sig: string; header: string }>('sealBackup', username, version, phrasePub),
    openHeader: (username: string, version: number, phraseSeed: string, header: string) =>
      call<{ identityPub: string; identitySeq: number } | null>(
        'openHeader',
        username,
        version,
        phraseSeed,
        header
      ),
    keepBackup: (version: number, phrasePub: string) =>
      call<void>('keepBackup', version, phrasePub),
    dropBackup: () => call<void>('dropBackup'),
    backupItems: (username: string) =>
      call<{ items: ItemUpload[]; upto: Uploaded } | null>('backupItems', username),
    backupDone: (upto: Uploaded) => call<void>('backupDone', upto),
    restoreItems: (username: string, items: ItemDown[]) =>
      call<Restored>('restoreItems', username, items),
    // The sealed part of a keys file, under `key` (made from the file's password on the page):
    // every epoch this device kept, its trust store and, with `identity`, the account's key.
    async sealKeys(
      key: CryptoKey,
      iv: Uint8Array,
      aad: Uint8Array,
      identity: boolean
    ): Promise<Uint8Array> {
      const plain = await call<Uint8Array>('keysPayload', identity)
      try {
        return await sealBox(key, iv, aad, plain)
      } finally {
        plain.fill(0)
      }
    },
    // Opens a keys file sealed under `key` and merges it into this device.
    async openKeys(
      key: CryptoKey,
      iv: Uint8Array,
      aad: Uint8Array,
      ct: Uint8Array,
      account: { identityPub: string | null; identitySeq: number }
    ): Promise<KeysImported | 'wrong' | 'damaged' | 'other_account'> {
      const plain = await openBox(key, iv, aad, ct)
      if (!plain) return 'wrong'
      try {
        return await call<KeysImported | 'damaged' | 'other_account'>(
          'takeKeys',
          plain,
          account.identityPub,
          account.identitySeq
        )
      } finally {
        plain.fill(0)
      }
    },
    forgetBefore: (at: number) => call<number>('forgetBefore', at),
    ask: () => call<Ask>('ask'),
    sealApproval: (d: Scanned, issuedAt: number) =>
      call<{ cert: Signed; secrets: string }>('sealApproval', d, issuedAt),
    openApproval: (secrets: string, identityPub: string, identitySeq: number) =>
      call<Received>('openApproval', secrets, identityPub, identitySeq),
    // Starts or stops holding the call roots of `gid`'s ended epochs for the grace window.
    callWatch: (gid: string, on: boolean) => call<void>('callWatch', gid, on),
    // The epochs of `gid` this device can make call keys for, with their device leaves.
    callState: (gid: string) => call<CallEpochs | null>('callState', gid),
    // Non-extractable AES-GCM keys of call `callId` (hex) in `scope`; null where this device
    // holds no root for the epoch.
    async callKeys(
      gid: string,
      scope: Scope,
      callId: string,
      asks: CallKeyAsk[]
    ): Promise<(CryptoKey | null)[]> {
      const raws = await call<(Uint8Array | null)[]>(
        'callKeyBytes',
        gid,
        scope,
        callId,
        asks.map(a => ({
          epoch: a.epoch,
          modeSeq: a.modeSeq,
          leaf: a.leaf,
          source: a.source,
          instance: a.instance,
        }))
      )
      return Promise.all(
        asks.map(async (a, i) => {
          const raw = raws[i]
          if (!raw) return null
          try {
            return await crypto.subtle.importKey('raw', raw.slice().buffer, 'AES-GCM', false, [
              a.use,
            ])
          } finally {
            raw.fill(0)
          }
        })
      )
    },
    // Lets go of the storage, keeping it.
    async close(): Promise<void> {
      at?.dev.free()
      at?.store.db.close()
      at = null
    },
    // Wipes the device's keys, then its storage.
    async forget(): Promise<void> {
      const o = at
      if (!o) return
      await call<void>('forget')
      o.dev.free()
      o.store.db.close()
      at = null
      await deps.wipe(o.scope)
    },
    // Wipes the device's keys and storage, and opens the storage again empty.
    async reset(): Promise<void> {
      const scope = opened().scope
      await methods.forget()
      await methods.start(scope, true)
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
    (err: unknown) => post({ e2ee: { id, ok: false, ...failure(err) } })
  )
}

// A failure as the page gets it: a refusal of the instance keeps its status and body.
const failure = (err: unknown) => {
  const e = (err && typeof err === 'object' ? err : {}) as { status?: unknown; data?: unknown }
  const error = err instanceof Error ? err.message : String(err)
  return typeof e.status === 'number' ? { error, status: e.status, data: e.data } : { error }
}
