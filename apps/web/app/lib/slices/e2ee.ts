// End-to-end encryption on this tab: once the account has an encryption device bound to this
// session and the instance has encryption on, it keeps the device's groups in sync, answers the
// delivery service's requests and keeps its KeyPackages stocked. The groups' states show here.
import { sendTo } from '../asks'
import type { Device, ReAuthBody, UserRef } from '../api/gen'
import { statusOf } from '../api_errors'
import type { AccountSession } from '../client/session'
import { e2eeApi, treeOf } from '../e2ee/api'
import {
  approveByQr,
  approveQr,
  certified,
  checkScan,
  deviceLabel,
  makeNewKey,
  ownKeyAlarm,
  receiveApproval,
  revokeOther,
  setApprovedOnly,
  setUp,
  unapprovedAlarms,
  type Alarm,
  type ApproveQr,
  type Checked,
  type DevicesApi,
  type DevicesDeps,
  type Revoked,
} from '../e2ee/devices'
import { type Holds } from '../e2ee/leaf_policy'
import { mls, scopeOf, type Mls } from '../e2ee/mls_client'
import { E2EE_PREFS, e2eePrefsSetting, type E2eePrefs } from '../e2ee/prefs'
import {
  incomingSas,
  parseSasFrame,
  startSas,
  type Sas,
  type SasDeps,
  type SasState,
} from '../e2ee/sas'
import {
  stateOf,
  trustBook,
  type AccountTrust,
  type TrustBook,
  type TrustRecord,
} from '../e2ee/trust'
import { b64u, unb64u } from '../e2ee/bytes'
import { sync, type GroupStatus, type Progress, type Sync, type SyncApi } from '../e2ee/sync'
import { limitsOf } from '../instance_limits'
import type { RChatState } from '../store_types'
import type { GetState, Handlers, SetState } from './ctx'

export interface E2eeState {
  groups: Record<string, GroupStatus>
  // Groups catching up after this device was away, while it lasts.
  progress: Progress | null
  holds: Record<string, Holds>
  // This browser's device for the account, once it is set up and bound to this session.
  device: { id: string; state: 'pending' | 'active' } | null
  // The account's devices as the directory lists them, with their names.
  own: Device[]
  // The account's record says only approved devices may read.
  approvedOnly: boolean
  // This device holds the account's key.
  holdsKey: boolean
  // The encrypted group of each DM this device knows.
  dms: Record<number, string>
  // The account's key isn't the one this device holds and no rotation it can check explains it.
  keyAlarm: Alarm | null
  // `needs_key`: the account has no encryption key yet and making one needs a confirmation.
  setup: 'idle' | 'working' | 'needs_key'
  // What this pending device shows to be approved.
  ask: string | null
  // An approval arrived that didn't come from the device that read this one's code.
  badApproval: boolean
  dialog: E2eeDialog | null
  // The account's key as the directory lists it.
  ownAek: string | null
  // What this device trusts about other accounts, by username.
  trust: Record<string, TrustRecord>
  // The emoji check under way with another account, or the one that just ended.
  verify: VerifyView | null
  prefs: E2eePrefs
}

export interface VerifyView {
  peer: string
  txn: string
  state: SasState
  emoji: number[] | null
  reason: string | null
}

// Another account's key and devices as this device sees them.
export interface PeerView {
  aek: string
  trust: AccountTrust
  devices: Device[]
}

// The encryption dialogs: making the account's key, the code this pending device shows,
// scanning another device's code, revoking or renaming a device, and replacing the key. They
// open over whatever dialog is open.
export type E2eeDialog =
  | { kind: 'setup' }
  | { kind: 'ask' }
  | { kind: 'scan' }
  | { kind: 'revoke'; id: string; label: string | null }
  | { kind: 'rename'; id: string; label: string | null }
  | { kind: 'new_key' }
  | { kind: 'verify'; user: UserRef; tab?: VerifyTab }

export type VerifyTab = 'number' | 'show' | 'scan' | 'emoji'

export const E2EE_EMPTY: E2eeState = {
  groups: {},
  progress: null,
  holds: {},
  device: null,
  own: [],
  approvedOnly: false,
  holdsKey: false,
  dms: {},
  keyAlarm: null,
  setup: 'idle',
  ask: null,
  badApproval: false,
  dialog: null,
  ownAek: null,
  trust: {},
  verify: null,
  prefs: E2EE_PREFS,
}

export interface E2eeActions {
  e2eeDialog(d: E2eeDialog | null): void
  // Sets this browser's device up; `reauth` confirms making the account's first key.
  e2eeSetUp(reauth?: ReAuthBody): Promise<void>
  // Marks the device the next sign-in sets up as a shared computer.
  e2eeSharedNext(on: boolean): void
  // Reads a scanned code: a pending device of this account the directory lists with that key.
  e2eeCheckScan(q: ApproveQr): Promise<Checked>
  e2eeApprove(q: ApproveQr): Promise<'approved' | 'mismatch' | 'not_pending'>
  // Revokes another device of the account, signed with the account's key when this device
  // holds it, else with `reauth`.
  e2eeRevoke(deviceId: string, reason: 'lost' | 'retired', reauth?: ReAuthBody): Promise<Revoked>
  // Replaces the account's key with a new one made on this device.
  e2eeNewKey(reauth: ReAuthBody): Promise<void>
  e2eeApprovedOnly(on: boolean): Promise<void>
  e2eeRename(deviceId: string, label: string): Promise<void>
  // Renews this device's keys in the encrypted group of DM `dm`.
  e2eeRotateNow(dm: number): Promise<void>
  // `username`'s key and devices, read again from the directory.
  e2eePeer(username: string): Promise<PeerView | null>
  // Marks `username`'s key `aek` verified, after comparing numbers or scanning their code.
  e2eeMarkVerified(username: string, aek: string): Promise<void>
  e2eeVerifyStart(username: string): void
  e2eeVerifyAccept(): void
  e2eeVerifyConfirm(): void
  e2eeVerifyCancel(): void
  e2eeVerifyDismiss(): void
  e2eeBlockDevice(username: string, device: string, on: boolean): Promise<void>
  e2eeVerifiedOnly(on: boolean): void
}

// What should show on every screen of an approved device: unapproved devices of the account a
// commit put into a group, and a replaced account key.
export const alarms = (e: E2eeState): Alarm[] => {
  if (e.device?.state !== 'active') return []
  const leaves = Object.values(e.holds).flatMap(h => h.ownUnapproved)
  return [...(e.keyAlarm ? [e.keyAlarm] : []), ...unapprovedAlarms(leaves, e.own)]
}

const UPKEEP_MS = 3_600_000
const OWNER_CHECK_MS = 5_000

// Whether this tab should run encryption for the signed-in account now.
export const e2eeWanted = (s: RChatState) =>
  !!s.token && !!s.me && !s.guest && s.settings.e2ee === true && s.wsStatus === 'green'

export function e2eeSlice(set: SetState, get: GetState, { acct }: { acct: AccountSession }) {
  // The account's sync on this tab. Only the tab that owns the device's worker runs it; the
  // others take over when that tab goes.
  let running: {
    sync: Sync
    mls: Mls
    scope: string
    owned: boolean
    username: string
    device: string
    book: TrustBook
  } | null = null
  // The emoji check under way.
  let sas: Sas | null = null
  let starting: string | null = null
  // The account this tab found without a device; it looks again when asked to (`refresh`).
  let idle: string | null = null
  let upkeep: (() => void) | null = null
  let watch: (() => void) | null = null
  // The next device this tab sets up is a shared computer.
  let sharedNext = false

  const ask = <T>(request: Parameters<typeof sendTo<T>>[1]) => sendTo<T>(acct, request)

  const api: SyncApi = {
    group: gid => ask(e2eeApi.group(gid)),
    handshakes: (gid, after) => ask(e2eeApi.handshakes(gid, { after })),
    welcomes: () => ask(e2eeApi.welcomes()),
    deleteWelcome: id => ask(e2eeApi.deleteWelcome(id)),
    tree: (gid, epoch) => ask(treeOf(gid, epoch)),
    groupInfo: (gid, resync) => ask(e2eeApi.groupInfo(gid, resync ? { resync: 1 } : {})),
    createGroup: (gid, body) => ask(e2eeApi.createGroup(gid, body)),
    commit: (gid, body) => ask(e2eeApi.commit(gid, body)),
    externalCommit: (gid, body) => ask(e2eeApi.externalCommit(gid, body)),
    selfUpdate: gid => ask(e2eeApi.selfUpdate(gid)),
    leave: gid => ask(e2eeApi.leave(gid)),
    problem: (gid, body) => ask(e2eeApi.problem(gid, body)),
    directory: username => ask(e2eeApi.userDevices(username)),
    me: () => ask(e2eeApi.me()),
    uploadKeyPackages: (id, body) => ask(e2eeApi.uploadKeyPackages(id, body)),
  }

  const patch = (fn: (e: E2eeState) => E2eeState) => set(s => ({ e2ee: fn(s.e2ee) }))

  const devicesApi: DevicesApi = {
    me: () => ask(e2eeApi.me()),
    putIdentity: body => ask(e2eeApi.putIdentity(body)),
    registerDevice: body => ask(e2eeApi.registerDevice(body)),
    bindChallenge: id => ask(e2eeApi.bindChallenge(id)),
    bind: (id, body) => ask(e2eeApi.bind(id, body)),
    directory: username => ask(e2eeApi.userDevices(username)),
    approve: (id, body) => ask(e2eeApi.approve(id, body)),
    approval: id => ask(e2eeApi.approval(id)),
    share: id => ask(e2eeApi.share(id)),
    revoke: (id, body) => ask(e2eeApi.revoke(id, body)),
    putAccount: body => ask(e2eeApi.putAccount(body)),
    rename: (id, label) => ask(e2eeApi.rename(id, { label })),
  }

  const devicesOf = (engine: Mls): DevicesDeps => ({
    ds: devicesApi,
    mls: engine,
    limits: limitsOf(get().instance).e2ee,
    now: () => acct.time.now(),
    label: deviceLabel(typeof navigator === 'undefined' ? '' : navigator.userAgent),
  })

  // The account's devices and key as the directory lists them, checked against the key this
  // device holds.
  const readOwn = async (engine: Mls, username: string) => {
    const dir = await devicesApi.directory(username)
    const held = await engine.identity()
    const marks = await engine.marks()
    const keyAlarm = ownKeyAlarm(username, held, marks?.identitySeq ?? 0, dir)
    if (!keyAlarm && dir.identity_seq !== null)
      await engine.noteMarks(dir.identity_seq, dir.account?.at ?? 0)
    patch(e => ({
      ...e,
      own: dir.devices,
      ownAek: dir.identity_pub,
      approvedOnly: dir.account?.approved_only ?? false,
      holdsKey: held !== null && held.pub === dir.identity_pub,
      keyAlarm,
    }))
  }

  // What this device shows while it waits for approval, or takes the approval that waits.
  const followApproval = async (engine: Mls, username: string, id: string, active: boolean) => {
    if (active) {
      if (await engine.identity()) return
      const got = await receiveApproval(devicesOf(engine), username, id).catch(e => {
        if (statusOf(e) === 404) return null
        throw e
      })
      if (got) patch(e => ({ ...e, badApproval: got === 'bad_code', ask: null }))
      return
    }
    const device = await engine.device()
    if (!device) return
    const a = await engine.ask()
    const qr = approveQr({
      username,
      deviceId: id,
      signaturePub: device.signaturePub,
      ephPub: a.ephPub,
      code: a.code,
    })
    patch(e => ({ ...e, ask: qr }))
  }

  const stop = () => {
    upkeep?.()
    upkeep = null
    watch?.()
    watch = null
    starting = null
    sas?.cancel()
    sas = null
    if (!running) return
    running.sync.stop()
    running.mls.close()
    running = null
    patch(() => E2EE_EMPTY)
  }

  const scheduleUpkeep = () => {
    upkeep?.()
    upkeep = acct.time.after(UPKEEP_MS, () => {
      upkeep = null
      if (running?.owned) void running.sync.upkeep().catch(() => {})
      scheduleUpkeep()
    })
  }

  const catchUp = async (s: Sync) => {
    await s.topUp().catch(() => {})
    for await (const p of s.catchUp()) void p
    await s.upkeep().catch(() => {})
  }

  // Runs the sync once this tab owns the device's worker, reading what the worker kept first.
  const takeOver = async () => {
    watch?.()
    watch = null
    const r = running
    if (!r || r.owned) return
    if (!r.mls.isOwner()) {
      watch = acct.time.after(OWNER_CHECK_MS, () => {
        watch = null
        void takeOver()
      })
      return
    }
    r.owned = true
    await r.sync.start()
    if (running !== r) return
    scheduleUpkeep()
    void catchUp(r.sync)
  }

  const start = async (username: string) => {
    const scope = scopeOf(acct.conn.origin, username)
    if (starting === scope || running?.scope === scope || idle === scope) return
    starting = scope
    const current = () => starting === scope && get().me?.username === username
    let engine: Mls | null = null
    try {
      engine = await mls(scope, true)
      let device = await engine.device()
      let me = device && current() ? await api.me() : null
      if (
        current() &&
        engine.isOwner() &&
        (!device || me?.device?.id !== device.id || device.shared)
      ) {
        patch(e => ({ ...e, setup: 'working' }))
        const done = await setUp(devicesOf(engine), {
          username,
          shared: sharedNext,
          reauth: async () => ({ fresh_session: true }),
        }).catch(e => {
          if (statusOf(e) === 401 || statusOf(e) === 400) return { kind: 'first' as const }
          throw e
        })
        sharedNext = false
        patch(e => ({ ...e, setup: done.kind === 'first' ? 'needs_key' : 'idle' }))
        device = await engine.device()
        me = device && current() ? await api.me() : null
      }
      const mine = me?.device
      if (!device || !current() || !mine || mine.id !== device.id) {
        engine.close()
        if (starting === scope) {
          starting = null
          idle = scope
        }
        return
      }
      const bound = {
        id: device.id,
        state: mine.state === 'active' ? 'active' : 'pending',
      } as const
      patch(e => ({ ...e, device: bound }))
      await followApproval(engine, username, bound.id, bound.state === 'active')
      await readOwn(engine, username).catch(() => {})
      const book = trustBook(
        { all: () => engine!.trust(), put: r => engine!.putTrust(r) },
        () => acct.time.now(),
        trust => patch(e => ({ ...e, trust }))
      )
      await book.load().catch(() => {})
      patch(e => ({ ...e, prefs: e2eePrefsSetting.read(acct.conn, username) }))
      const s = sync({
        ds: {
          ...api,
          directory: async u => {
            const dir = await api.directory(u)
            if (dir && u !== username) await book.see(u, dir).catch(() => {})
            return dir
          },
        },
        mls: engine,
        self: { username, device: device.id },
        site: () => {
          const st = get()
          const limits = limitsOf(st.instance).e2ee
          return {
            host: (st.instance?.host ?? '').toLowerCase(),
            dsKey: st.instance?.e2ee_ds_key ?? null,
            complianceKey: st.settings.e2ee_compliance_key ?? null,
            limits,
          }
        },
        refreshSite: async () => {
          await get().loadInstance(undefined, 'no-cache')
        },
        trust: book.view,
        now: () => acct.time.now(),
        wait: ms => new Promise(resolve => acct.time.after(ms, () => resolve())),
        status: (gid, st) =>
          patch(e => {
            const groups = { ...e.groups }
            if (st) groups[gid] = st
            else delete groups[gid]
            return { ...e, groups }
          }),
        progress: p => patch(e => ({ ...e, progress: p })),
        holds: (gid, h) => patch(e => ({ ...e, holds: { ...e.holds, [gid]: h } })),
        dm: (dm, gid) =>
          patch(e => (e.dms[dm] === gid ? e : { ...e, dms: { ...e.dms, [dm]: gid } })),
      })
      if (!current()) {
        engine.close()
        return
      }
      running = { sync: s, mls: engine, scope, owned: false, username, device: device.id, book }
      starting = null
      await takeOver()
    } catch {
      engine?.close()
      if (starting === scope) starting = null
    }
  }

  // Starts or stops with the session, the switch and the connection; a reconnect reads every
  // group's log again and tops the KeyPackages up.
  const follow = (s: RChatState, prev: RChatState) => {
    const username = s.me?.username
    if (!e2eeWanted(s) || !username) {
      if (!s.token || !username || s.settings.e2ee !== true) stop()
      if (!s.token) idle = null
      return
    }
    const scope = scopeOf(acct.conn.origin, username)
    if (running && running.scope !== scope) stop()
    if (!running) {
      void start(username)
      return
    }
    if (prev.wsStatus !== 'green' && running.owned) void catchUp(running.sync)
  }

  const owned = () => (running?.owned ? running.sync : null)
  const handlers = {
    e2ee_handshake: ev =>
      void owned()
        ?.onHandshake(ev)
        .catch(() => {}),
    e2ee_commit_request: ev =>
      void owned()
        ?.onCommitRequest(ev)
        .catch(() => {}),
    e2ee_create_request: ev =>
      void owned()
        ?.onCreateRequest(ev)
        .catch(() => {}),
    e2ee_welcome: ev =>
      void owned()
        ?.onWelcome(ev)
        .catch(() => {}),
    e2ee_keypackages_low: ev =>
      void owned()
        ?.onKeyPackagesLow(ev)
        .catch(() => {}),
    e2ee_device: ev => {
      const r = running
      r?.sync.directoryChanged(ev.username)
      if (!r || ev.username !== r.username) return
      if (ev.device_id === r.device && ev.state === 'revoked') return void signedOut(r)
      if (ev.device_id === r.device && ev.state === 'active') void approved(r)
      void readOwn(r.mls, r.username).catch(() => {})
    },
    e2ee_identity: ev => {
      const r = running
      r?.sync.directoryChanged(ev.username)
      if (r && ev.username === r.username) void readOwn(r.mls, r.username).catch(() => {})
      else if (r?.book.get(ev.username))
        void devicesApi
          .directory(ev.username)
          .then(dir => r.book.see(ev.username, dir))
          .catch(() => {})
    },
    e2ee_approval: ev => {
      const r = running
      if (r && ev.device_id === r.device) void approved(r)
    },
    e2ee_verify: ev => {
      const r = running
      if (!r || ev.from === r.username) return
      const f = parseSasFrame(ev.payload)
      if (!f) return
      if (ev.to_device !== null && ev.to_device !== r.device) {
        // Another device of this account took the check up.
        if (sas?.txn === ev.txn && sas.state() === 'incoming') {
          sas = null
          patch(e => ({ ...e, verify: null }))
        }
        return
      }
      if (f.kind === 'start') {
        if (sas && live(sas)) return
        void sasDeps(r, ev.from).then(d => {
          if (!d || (sas && live(sas))) return
          sas = incomingSas(d, f, ev.device)
          showSas()
        })
        return
      }
      if (sas && sas.txn === ev.txn && sas.peer === ev.from) sas.onFrame(f, ev.device)
    },
  } satisfies Handlers

  const live = (x: Sas) => x.state() !== 'verified' && x.state() !== 'failed'

  const showSas = () =>
    patch(e => ({
      ...e,
      verify: sas
        ? {
            peer: sas.peer,
            txn: sas.txn,
            state: sas.state(),
            emoji: sas.emoji(),
            reason: sas.reason(),
          }
        : null,
    }))

  // What an emoji check with `peer` runs on: this approved device's keys, and the peer's
  // devices as the directory lists them, certified under the key this device trusts for them.
  const sasDeps = async (r: NonNullable<typeof running>, peer: string): Promise<SasDeps | null> => {
    const st = get().e2ee
    const own = await r.mls.device().catch(() => null)
    const aek = st.ownAek ? unb64u(st.ownAek) : null
    const sig = own ? unb64u(own.signaturePub) : null
    if (st.device?.state !== 'active' || !aek || !sig) return null
    return {
      me: { username: r.username, device: r.device, aek, signaturePub: sig },
      peer,
      send: (payload, toDevice, txn) =>
        void acct.conn.ws.sendVerify({
          type: 'e2ee_verify',
          to: peer,
          device: toDevice,
          txn,
          payload,
        }),
      keys: async device => {
        const dir = await devicesApi.directory(peer).catch(() => null)
        if (!dir) return null
        await r.book.see(peer, dir).catch(() => {})
        const key = r.book.get(peer)?.first_aek
        const dev = dir.devices.find(d => d.id === device)
        const pub = dev ? unb64u(dev.signature_pub) : null
        const k = key ? unb64u(key) : null
        if (!dev || dev.state === 'revoked' || !key || !k || !pub) return null
        return certified(peer, dev, key) ? { aek: k, signaturePub: pub } : null
      },
      time: acct.time,
      changed: showSas,
      verified: aek => void r.book.verify(peer, b64u(aek)).catch(() => {}),
    }
  }

  // This pending device was approved: it takes the key the approving device left.
  const approved = async (r: NonNullable<typeof running>) => {
    patch(e => (e.device ? { ...e, device: { ...e.device, state: 'active' } } : e))
    await followApproval(r.mls, r.username, r.device, true).catch(() => {})
    await readOwn(r.mls, r.username).catch(() => {})
  }

  // Another device of the account revoked this one: its keys go, and it stays without a device
  // until set up again.
  const signedOut = async (r: NonNullable<typeof running>) => {
    const engine = r.mls
    idle = r.scope
    stop()
    await engine.forget().catch(() => {})
  }

  const scopeNow = () => {
    const username = get().me?.username
    return username ? { username, scope: scopeOf(acct.conn.origin, username) } : null
  }

  const actions: E2eeActions = {
    e2eeDialog: d => patch(e => ({ ...e, dialog: d })),
    e2eeSetUp: async reauth => {
      const at = scopeNow()
      if (!at) return
      patch(e => ({ ...e, setup: 'working' }))
      const engine = running?.scope === at.scope ? running.mls : await mls(at.scope, true)
      try {
        const done = await setUp(devicesOf(engine), {
          username: at.username,
          shared: sharedNext,
          ...(reauth ? { reauth: async () => reauth } : {}),
        })
        sharedNext = false
        patch(e => ({ ...e, setup: done.kind === 'first' ? 'needs_key' : 'idle' }))
      } catch (e) {
        patch(x => ({ ...x, setup: 'needs_key' }))
        throw e
      } finally {
        if (running?.mls !== engine) engine.close()
      }
      idle = null
      if (running?.scope === at.scope) stop()
      follow(get(), get())
    },
    e2eeSharedNext: on => {
      sharedNext = on
    },
    e2eeCheckScan: async q => {
      const r = running
      if (!r) return { kind: 'mismatch' }
      return checkScan(devicesOf(r.mls), r.username, q)
    },
    e2eeApprove: async q => {
      const r = running
      if (!r) return 'mismatch'
      const out = await approveByQr(devicesOf(r.mls), r.username, q)
      await readOwn(r.mls, r.username).catch(() => {})
      return out
    },
    e2eeRevoke: async (deviceId, reason, reauth) => {
      const r = running
      if (!r) return 'needs_reauth'
      const out = await revokeOther(devicesOf(r.mls), deviceId, reason, reauth)
      await readOwn(r.mls, r.username).catch(() => {})
      return out
    },
    e2eeNewKey: async reauth => {
      const r = running
      if (!r) throw new Error('Set up encryption on this device first')
      await makeNewKey(devicesOf(r.mls), r.username, reauth)
      await readOwn(r.mls, r.username).catch(() => {})
    },
    e2eeApprovedOnly: async on => {
      const r = running
      if (!r) return
      await setApprovedOnly(devicesOf(r.mls), on)
      await readOwn(r.mls, r.username).catch(() => {})
    },
    e2eeRename: async (deviceId, label) => {
      const r = running
      if (!r) return
      await devicesApi.rename(deviceId, label)
      await readOwn(r.mls, r.username).catch(() => {})
    },
    e2eeRotateNow: async dm => {
      const s = owned()
      const gid = s?.groupOf(`d:${dm}`)
      if (s && gid) await s.rotateNow(gid)
    },
    e2eePeer: async username => {
      const r = running
      if (!r) return null
      const dir = await devicesApi.directory(username)
      if (username !== r.username) await r.book.see(username, dir)
      const rec = r.book.get(username)
      const aek = rec?.first_aek ?? dir.identity_pub
      if (!aek) return null
      return { aek, trust: rec ? stateOf(rec, aek) : 'unverified', devices: dir.devices }
    },
    e2eeMarkVerified: async (username, aek) => {
      await running?.book.verify(username, aek)
    },
    e2eeVerifyStart: username => {
      const r = running
      if (!r || (sas && live(sas))) return
      void sasDeps(r, username).then(d => {
        if (!d || (sas && live(sas))) return
        sas = startSas(d)
        showSas()
      })
    },
    e2eeVerifyAccept: () => sas?.accept(),
    e2eeVerifyConfirm: () => sas?.confirm(),
    e2eeVerifyCancel: () => sas?.cancel(),
    e2eeVerifyDismiss: () => {
      if (sas && live(sas)) sas.cancel()
      sas = null
      showSas()
    },
    e2eeBlockDevice: async (username, device, on) => {
      await running?.book.block(username, device, on)
    },
    e2eeVerifiedOnly: on => {
      const username = get().me?.username
      if (!username) return
      const prefs = { ...get().e2ee.prefs, verifiedOnly: on }
      e2eePrefsSetting.write(acct.conn, prefs, username)
      patch(e => ({ ...e, prefs }))
    },
  }

  return {
    handlers,
    actions,
    follow,
    forget: () => {
      idle = null
      stop()
    },
    // Looks for this account's device again, once one was set up or bound.
    refresh: () => {
      idle = null
      follow(get(), get())
    },
    // The running sync, for the screens that send and read encrypted content.
    sync: () => owned(),
  }
}
