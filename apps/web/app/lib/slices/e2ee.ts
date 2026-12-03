// End-to-end encryption on this tab: once the account has an encryption device bound to this
// session and the instance has encryption on, it keeps the device's groups in sync, answers the
// delivery service's requests and keeps its KeyPackages stocked. The groups' states show here.
import { sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { e2eeApi, treeOf } from '../e2ee/api'
import { directoryTrust, type Holds } from '../e2ee/leaf_policy'
import { mls, scopeOf, type Mls } from '../e2ee/mls_client'
import { sync, type GroupStatus, type Progress, type Sync, type SyncApi } from '../e2ee/sync'
import { limitsOf } from '../instance_limits'
import type { RChatState } from '../store_types'
import type { GetState, Handlers, SetState } from './ctx'

export interface E2eeState {
  groups: Record<string, GroupStatus>
  // Groups catching up after this device was away, while it lasts.
  progress: Progress | null
  holds: Record<string, Holds>
}

export const E2EE_EMPTY: E2eeState = { groups: {}, progress: null, holds: {} }

const UPKEEP_MS = 3_600_000
const OWNER_CHECK_MS = 5_000

// Whether this tab should run encryption for the signed-in account now.
export const e2eeWanted = (s: RChatState) =>
  !!s.token && !!s.me && !s.guest && s.settings.e2ee === true && s.wsStatus === 'green'

export function e2eeSlice(set: SetState, get: GetState, { acct }: { acct: AccountSession }) {
  // The account's sync on this tab. Only the tab that owns the device's worker runs it; the
  // others take over when that tab goes.
  let running: { sync: Sync; mls: Mls; scope: string; owned: boolean } | null = null
  let starting: string | null = null
  // The account this tab found without a device; it looks again when asked to (`refresh`).
  let idle: string | null = null
  let upkeep: (() => void) | null = null
  let watch: (() => void) | null = null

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

  const stop = () => {
    upkeep?.()
    upkeep = null
    watch?.()
    watch = null
    starting = null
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
      const device = await engine.device()
      const me = device && current() ? await api.me() : null
      if (!device || !current() || me?.device?.id !== device.id) {
        engine.close()
        if (starting === scope) {
          starting = null
          idle = scope
        }
        return
      }
      const s = sync({
        ds: api,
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
        trust: directoryTrust,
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
      })
      if (!current()) {
        engine.close()
        return
      }
      running = { sync: s, mls: engine, scope, owned: false }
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
    e2ee_device: ev => running?.sync.directoryChanged(ev.username),
    e2ee_identity: ev => running?.sync.directoryChanged(ev.username),
  } satisfies Handlers

  return {
    handlers,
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
