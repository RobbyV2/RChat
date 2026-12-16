// Keeps this device's encryption groups in step with the delivery service: it reads each
// group's handshake log in order, joins from Welcomes, answers create and commit requests,
// joins again when the group can't be read, renews its own keys on schedule and keeps its
// KeyPackage stock up. Requests go out from the page; every MLS step runs in the worker that
// owns the device (`mls_client.ts`), which keeps the result before answering.
import type {
  CommitOut,
  Directory,
  E2eeMe,
  ExternalOut,
  GroupInfoOut,
  GroupView,
  Handshake,
  Slot,
  Welcome,
} from '../api/gen'
import { b64u, hex, unb64u, unhex } from './bytes'
import { decodeRChatGroup, encodeRChatGroup, type RChatGroupFields } from './certs'
import { checkLeaves, type Holds, type PolicyLeaf, type Rule, type TrustView } from './leaf_policy'
import type { Mls, MemberLeaf, OwnCommit, StagedCommit } from './mls_client'
import type { Scope } from './envelope'
import { profileKeyText } from './profile'

export type GroupState = 'live' | 'waiting' | 'paused' | 'resyncing' | 'catching_up'

// What the page shows of a group.
export interface GroupStatus {
  epoch: number
  state: GroupState
}

export interface Progress {
  done: number
  total: number
}

// The delivery service's routes the sync uses. Refusals throw errors with an HTTP `status`.
export interface SyncApi {
  group(gid: string): Promise<GroupView>
  handshakes(gid: string, after: number): Promise<Handshake[]>
  welcomes(): Promise<Welcome[]>
  deleteWelcome(id: number): Promise<unknown>
  tree(gid: string, epoch: number): Promise<Uint8Array>
  groupInfo(gid: string, resync: boolean): Promise<GroupInfoOut>
  createGroup(gid: string, body: { group_info: string; tree: string }): Promise<unknown>
  commit(
    gid: string,
    body: {
      epoch: number
      after: number
      refs: string[]
      commit: string
      group_info: string
      welcome: string | null
    }
  ): Promise<CommitOut>
  externalCommit(
    gid: string,
    body: { epoch: number; commit: string; group_info: string }
  ): Promise<ExternalOut>
  selfUpdate(gid: string): Promise<Slot>
  leave(gid: string): Promise<unknown>
  problem(gid: string, body: { kind: string; epoch: number; detail?: string }): Promise<unknown>
  directory(username: string): Promise<Directory | null>
  me(): Promise<E2eeMe>
  uploadKeyPackages(
    id: string,
    body: { keypackages: string[]; last_resort?: string | null }
  ): Promise<{ count: number }>
}

export interface SyncSite {
  // The instance host as groups are bound to it, lowercase.
  host: string
  // The delivery service's key (base64url); null while encryption was never turned on.
  dsKey: string | null
  complianceKey: string | null
  limits: {
    catchup_max_mib: number
    keypackages_per_device: number
    keypackage_days: number
    key_retention_days: number
  }
}

export interface SyncDeps {
  // The delivery service.
  ds: SyncApi
  mls: Pick<
    Mls,
    | 'groups'
    | 'create'
    | 'keep'
    | 'stage'
    | 'merge'
    | 'discard'
    | 'commit'
    | 'confirm'
    | 'joinWelcome'
    | 'externalJoin'
    | 'members'
    | 'binding'
    | 'drop'
    | 'keyPackages'
  >
  self: { username: string; device: string; signaturePub: string }
  site: () => SyncSite
  // Reads the instance's facts again: its delivery key appears once encryption is first used.
  refreshSite?: () => Promise<void>
  trust: TrustView
  // Milliseconds; and a wait the caller's scheduler ends.
  now: () => number
  wait: (ms: number) => Promise<void>
  random?: () => number
  status?: (gid: string, s: GroupStatus | null) => void
  progress?: (p: Progress | null) => void
  holds?: (gid: string, h: Holds) => void
  // The encrypted group of a DM, as the sync learns it.
  dm?: (dm: number, gid: string) => void
  // The device joined group `gid` again past epochs it never read: fill them from elsewhere.
  gap?: (gid: string) => Promise<unknown>
}

export const SYNC_TRIES = 5
export const ROTATE_SECS = 7 * 86_400
export const LAST_RESORT_SECS = 14 * 86_400
const PAGE = 50
const UPLOAD_MAX = 32
const DECRYPT_FAILURES = 3
const AUDIENCE: Record<string, RChatGroupFields['audience']> = { dm: 1, everyone: 2, viewset: 3 }

export const PAUSED_TEXT = "Someone who shouldn't be here was added. Messages here are paused."
export const RESYNC_TEXT = 'Reconnecting to encryption'
export const AWAY_TEXT = "Messages from while this device was away can't be decrypted on it."

interface Tracked {
  epoch: number
  after: number
  at: number
  ownAt: number | null
  state: GroupState
  failures: number
  // When, in a random spot of the hour after its keys turn a week old, this device renews them.
  offset: number
}

const statusOf = (e: unknown) =>
  typeof e === 'object' && e !== null && 'status' in e && typeof e.status === 'number'
    ? e.status
    : 0

// A step that can't go on: the group joins again.
class OutOfSync extends Error {}

const b64uOf = (hexText: string) => b64u(unhex(hexText) ?? new Uint8Array())

const bindingOf = (ext: string) => {
  const bytes = unhex(ext)
  return bytes ? decodeRChatGroup(bytes) : null
}

const policyLeaf = (l: Omit<MemberLeaf, 'index'> & { index?: number }): PolicyLeaf => ({
  leaf: l.index ?? null,
  kind: l.kind,
  username: l.username,
  device: l.device_id,
  signaturePub: b64uOf(l.signature_pub),
})

// The leaves a commit brings or changes, as the policy reads them.
export const changedLeaves = (staged: StagedCommit, before: readonly MemberLeaf[]) => {
  const out: PolicyLeaf[] = staged.added.map(h => policyLeaf(h))
  for (const u of staged.updated) {
    const old = before.find(l => l.index === u.index)
    if (!old) out.push(policyLeaf(u))
    else if (
      old.kind !== u.kind ||
      old.username !== u.username ||
      old.device_id !== u.device_id ||
      old.signature_pub !== u.signature_pub
    )
      out.push({ ...policyLeaf(u), changedKey: staged.committer !== null })
  }
  return out
}

export function sync(deps: SyncDeps) {
  const { ds, mls, self } = deps
  const random = deps.random ?? Math.random
  const secs = () => Math.floor(deps.now() / 1000)
  const groups = new Map<string, Tracked>()
  const views = new Map<string, GroupView>()
  const dms = new Map<number, string>()
  const dirs = new Map<string, Promise<Directory | null>>()
  const chains = new Map<string, Promise<unknown>>()
  let stopped = false

  const status = (gid: string) => {
    const g = groups.get(gid)
    deps.status?.(gid, g ? { epoch: g.epoch, state: g.state } : null)
  }
  const track = (gid: string, epoch: number, after: number, at: number, ownAt: number | null) => {
    const g = groups.get(gid)
    const next: Tracked = {
      epoch,
      after,
      at,
      ownAt,
      state: g?.state === 'paused' ? 'paused' : 'live',
      failures: 0,
      offset: g?.offset ?? Math.floor(random() * 3_600),
    }
    groups.set(gid, next)
    status(gid)
    return next
  }
  const setState = (gid: string, state: GroupState) => {
    const g = groups.get(gid)
    if (!g || g.state === state) return
    g.state = state
    status(gid)
  }
  const forget = (gid: string) => {
    groups.delete(gid)
    views.delete(gid)
    for (const [dm, g] of dms) if (g === gid) dms.delete(dm)
    deps.status?.(gid, null)
  }

  // Runs `step` after every step already queued for the group.
  const queued = <T>(gid: string, step: () => Promise<T>): Promise<T> => {
    const run = (chains.get(gid) ?? Promise.resolve()).then(step, step)
    const tail = run.catch(() => {})
    chains.set(gid, tail)
    void tail.then(() => {
      if (chains.get(gid) === tail) chains.delete(gid)
    })
    return run
  }

  const viewOf = async (gid: string, fresh = false) => {
    let v = fresh ? undefined : views.get(gid)
    if (!v) {
      v = await ds.group(gid)
      views.set(gid, v)
      if (v.dm_id !== null) {
        dms.set(v.dm_id, gid)
        deps.dm?.(v.dm_id, gid)
      }
    }
    return v
  }
  const directory = (username: string) => {
    let d = dirs.get(username)
    if (!d) {
      d = ds.directory(username).catch(() => null)
      dirs.set(username, d)
    }
    return d
  }

  // The site with the delivery service's key, read again when the one held is missing or not of
  // the profile's suite (a copy of the instance's document from before its keys changed).
  const siteWithKey = async () => {
    if (!profileKeyText(deps.site().dsKey ?? '')) await deps.refreshSite?.().catch(() => {})
    return deps.site()
  }

  const report = (gid: string, kind: 'binding' | 'policy', epoch: number, detail?: string) =>
    ds.problem(gid, { kind, epoch, ...(detail ? { detail } : {}) }).catch(() => {})

  // The binding a joined group must carry: this instance, the group's space, generation and
  // audience, and the delivery service as its only external sender.
  const bindingHolds = (site: SyncSite, v: GroupView, ext: string, senders: string[]) => {
    const b = bindingOf(ext)
    const dsBytes = site.dsKey ? unb64u(site.dsKey) : null
    const ds = dsBytes ? hex(dsBytes) : null
    return b !== null &&
      b.instance === site.host &&
      b.spaceId === v.space_id &&
      b.generation === v.generation &&
      b.audience === AUDIENCE[v.audience] &&
      ds !== null &&
      senders.length === 1 &&
      senders[0] === ds
      ? b
      : null
  }

  const verdict = async (gid: string, leaves: PolicyLeaf[]) => {
    const v = await viewOf(gid)
    const bound = await mls.binding(gid).catch(() => null)
    const group = bound ? bindingOf(bound.ext) : null
    if (!group) return { ok: false as const, rule: 2 as Rule }
    return checkLeaves(leaves, {
      group,
      dmParticipants: v.dm_id !== null ? v.dm_users : undefined,
      serverPublicNow: false,
      directory,
      trust: deps.trust,
      self: self.username,
      selfDevice: self.device,
      selfKey: self.signaturePub,
    })
  }

  const pause = (gid: string, epoch: number, rule: Rule) => {
    setState(gid, 'paused')
    void report(gid, 'policy', epoch, `rule ${rule}`)
  }

  // Reads the group's log after the last handshake read, in order.
  const pull = async (gid: string) => {
    const g = groups.get(gid)
    if (!g || g.state === 'paused') return
    const max = deps.site().limits.catchup_max_mib * 1024 * 1024
    let read = 0
    for (;;) {
      let page: Handshake[]
      try {
        page = await ds.handshakes(gid, g.after)
      } catch (e) {
        if (statusOf(e) === 410) throw new OutOfSync('Log pruned')
        throw e
      }
      for (const h of page) {
        read += h.data.length
        if (read > max) throw new OutOfSync('Backlog too large')
        if (h.epoch < g.epoch) {
          g.after = h.id
          continue
        }
        if (h.epoch > g.epoch) throw new OutOfSync('Missing epochs')
        let out
        try {
          out = await mls.stage(gid, h.data)
        } catch {
          throw new OutOfSync('Unreadable handshake')
        }
        if (out.kind === 'proposal') {
          g.after = h.id
          continue
        }
        const checked = await verdict(gid, changedLeaves(out.staged, out.leaves))
        if (!checked.ok) {
          await mls.discard(gid)
          pause(gid, g.epoch, checked.rule)
          return
        }
        deps.holds?.(gid, checked.holds)
        let epoch
        try {
          epoch = await mls.merge(gid, h.created_at, h.id)
        } catch {
          throw new OutOfSync('Merge failed')
        }
        Object.assign(g, { epoch, after: h.id, at: h.created_at, failures: 0 })
        status(gid)
      }
      if (page.length < PAGE) return
    }
  }

  const jitter = (attempt: number) => Math.min(2_000, 250 * 2 ** attempt) * (0.5 + random() / 2)

  // Joins the group again with a commit of this device's own; 'gone' when the delivery service
  // no longer wants this device in it.
  const rejoin = async (gid: string): Promise<'ok' | 'gone'> => {
    setState(gid, 'resyncing')
    for (let attempt = 0; attempt < SYNC_TRIES; attempt++) {
      let info: GroupInfoOut
      try {
        info = await ds.groupInfo(gid, true)
      } catch (e) {
        if (statusOf(e) === 404) {
          await mls.drop(gid)
          forget(gid)
          return 'gone'
        }
        throw e
      }
      const made = await mls.externalJoin(gid, info.group_info, info.tree)
      let out: ExternalOut
      try {
        out = await ds.externalCommit(gid, {
          epoch: info.epoch,
          commit: made.commit,
          group_info: made.groupInfo,
        })
      } catch (e) {
        await mls.discard(gid)
        const s = statusOf(e)
        if (s === 404) {
          await mls.drop(gid)
          forget(gid)
          return 'gone'
        }
        if (s === 409) {
          await deps.wait(jitter(attempt))
          continue
        }
        setState(gid, 'live')
        throw e
      }
      const at = secs()
      const before = groups.get(gid)?.epoch
      const epoch = await mls.confirm(gid, at, out.id)
      track(gid, epoch, out.id, at, at)
      if (before !== undefined && before + 1 < epoch) void deps.gap?.(gid)?.catch(() => {})
      const bound = await mls.binding(gid)
      const v = await viewOf(gid, true)
      if (!bindingHolds(await siteWithKey(), v, bound.ext, bound.externalSenders)) {
        void report(gid, 'binding', epoch)
        await mls.drop(gid)
        forget(gid)
        return 'gone'
      }
      const leaves = (await mls.members(gid)).map(policyLeaf)
      const checked = await verdict(gid, leaves)
      if (!checked.ok) pause(gid, epoch, checked.rule)
      else deps.holds?.(gid, checked.holds)
      return 'ok'
    }
    setState(gid, 'live')
    return 'ok'
  }

  // Reads the log, and joins again when that fails.
  const catchUpGroup = async (gid: string) => {
    try {
      await pull(gid)
    } catch (e) {
      if (!(e instanceof OutOfSync)) throw e
      await mls.discard(gid).catch(() => {})
      await rejoin(gid)
    }
  }

  // Joins every waiting Welcome, oldest first.
  const welcomes = async () => {
    const list = await ds.welcomes()
    for (const w of list) await queued(w.group_id, () => welcome(w))
  }

  const welcome = async (w: Welcome) => {
    const gid = w.group_id
    const have = groups.get(gid)
    if (have && have.epoch >= w.epoch) {
      await ds.deleteWelcome(w.id)
      return
    }
    const v = await viewOf(gid, true)
    let joined
    try {
      const tree = await ds.tree(gid, w.epoch)
      joined = await mls.joinWelcome(w.data, tree)
    } catch {
      await ds.deleteWelcome(w.id).catch(() => {})
      await rejoin(gid)
      return
    }
    const site = await siteWithKey()
    if (joined.gid !== gid || !bindingHolds(site, v, joined.ext, joined.externalSenders)) {
      await mls.drop(joined.gid)
      await ds.deleteWelcome(w.id)
      void report(gid, 'binding', w.epoch)
      return
    }
    const checked = await verdict(gid, joined.leaves.map(policyLeaf))
    const at = secs()
    const epoch = await mls.keep(gid, at, 0)
    track(gid, epoch, 0, at, null)
    await ds.deleteWelcome(w.id)
    if (!checked.ok) pause(gid, epoch, checked.rule)
    else {
      deps.holds?.(gid, checked.holds)
      await catchUpGroup(gid)
    }
  }

  // Commits `refs` at `epoch`, again after processing a newer log while that still applies.
  const commitAt = async (
    gid: string,
    epoch: number,
    refs: string[],
    path: boolean,
    after: (g: Tracked) => number
  ) => {
    for (let attempt = 0; attempt < SYNC_TRIES; attempt++) {
      const g = groups.get(gid)
      if (!g || g.state !== 'live' || g.epoch !== epoch) return false
      let made: OwnCommit
      try {
        made = await mls.commit(gid, refs, path)
      } catch {
        return false
      }
      const checked = await verdict(gid, changedLeaves(made.staged, await mls.members(gid)))
      if (!checked.ok) {
        await mls.discard(gid)
        void report(gid, 'policy', epoch, `rule ${checked.rule}`)
        return false
      }
      deps.holds?.(gid, checked.holds)
      let out: CommitOut
      try {
        out = await ds.commit(gid, {
          epoch,
          after: after(g),
          refs,
          commit: made.commit,
          group_info: made.groupInfo,
          welcome: made.welcome,
        })
      } catch (e) {
        await mls.discard(gid)
        if (statusOf(e) !== 409) return false
        await catchUpGroup(gid)
        await deps.wait(jitter(attempt))
        continue
      }
      const at = secs()
      const next = await mls.confirm(gid, at, out.id)
      Object.assign(g, { epoch: next, after: out.id, at, ownAt: at, failures: 0 })
      status(gid)
      return true
    }
    return false
  }

  const ownDevice = (id: string) => id === self.device

  const handle = {
    // Reads what this device keeps, then catches every group up.
    // Takes up the groups the worker kept, and learns which DM each belongs to.
    async start() {
      const kept = await mls.groups()
      for (const m of kept) track(m.gid, m.epoch, m.after, m.at, m.ownAt)
      for (const m of kept) void viewOf(m.gid).catch(() => {})
    },
    stop() {
      stopped = true
    },
    onHandshake(ev: { group: string; id: number }) {
      const g = groups.get(ev.group)
      if (!g || ev.id <= g.after) return Promise.resolve()
      return queued(ev.group, () => catchUpGroup(ev.group))
    },
    onCommitRequest(ev: {
      group: string
      epoch: number
      refs: string[]
      reason: string
      device_id: string
    }) {
      if (!ownDevice(ev.device_id)) return Promise.resolve(false)
      return queued(ev.group, async () => {
        await catchUpGroup(ev.group)
        return commitAt(ev.group, ev.epoch, ev.refs, ev.reason !== 'add', g => g.after)
      })
    },
    onCreateRequest(ev: {
      group: string
      space: string
      audience: string
      compliance: boolean
      public: boolean
      device_id: string
    }) {
      if (!ownDevice(ev.device_id)) return Promise.resolve(false)
      return queued(ev.group, async () => {
        if (groups.has(ev.group)) return false
        const site = await siteWithKey()
        const audience = AUDIENCE[ev.audience]
        const complianceKey = ev.compliance ? site.complianceKey : ''
        if (!site.dsKey || !profileKeyText(site.dsKey) || !audience || complianceKey === null)
          return false
        const v = await viewOf(ev.group, true)
        const ext = encodeRChatGroup({
          instance: site.host,
          audience,
          spaceId: ev.space,
          generation: v.generation,
          compliance: ev.compliance,
          public: ev.public,
          complianceKey,
        })
        const made = await mls.create(ev.group, hex(ext), site.dsKey)
        try {
          await ds.createGroup(ev.group, { group_info: made.groupInfo, tree: made.tree })
        } catch {
          await mls.drop(ev.group)
          return false
        }
        const at = secs()
        const epoch = await mls.keep(ev.group, at, 0)
        track(ev.group, epoch, 0, at, at)
        return true
      })
    },
    onWelcome(ev: { device_id: string }) {
      if (!ownDevice(ev.device_id)) return Promise.resolve()
      return welcomes()
    },
    onKeyPackagesLow(ev: { device_id: string; count: number }) {
      if (!ownDevice(ev.device_id)) return Promise.resolve()
      return topUp(ev.count, null)
    },
    // The account's directory entry changed: read it again next time.
    directoryChanged(username: string) {
      dirs.delete(username)
    },
    resync: (gid: string) => queued(gid, () => rejoin(gid)),
    // Walks every group's log, most recently active first, then the Welcome queue.
    async *catchUp(): AsyncGenerator<Progress> {
      const order = [...groups.entries()].sort((a, b) => b[1].at - a[1].at).map(([gid]) => gid)
      const total = order.length
      let done = 0
      deps.progress?.({ done, total })
      yield { done, total }
      for (const gid of order) {
        if (stopped) break
        setState(gid, 'catching_up')
        await queued(gid, () => catchUpGroup(gid)).catch(() => {})
        if (groups.get(gid)?.state === 'catching_up') setState(gid, 'live')
        done += 1
        deps.progress?.({ done, total })
        yield { done, total }
      }
      deps.progress?.(null)
      await welcomes().catch(() => {})
    },
    // Tops the KeyPackage stock back up at sign-in and on reconnect.
    async topUp() {
      const me = await ds.me()
      const d = me.device
      if (!d || !ownDevice(d.id)) return
      await topUp(d.keypackages, d.last_resort_at ?? null)
    },
    // When this device renews its keys in a small group: a week after its last commit there, at
    // a random time in the following hour.
    selfUpdateDue(gid: string): number | null {
      const g = groups.get(gid)
      if (!g || g.state !== 'live') return null
      return (g.ownAt ?? g.at) + ROTATE_SECS + g.offset
    },
    // Renews this device's keys in every group where that is due.
    async upkeep() {
      for (const gid of [...groups.keys()]) {
        const due = handle.selfUpdateDue(gid)
        if (due === null || due > secs() || stopped) continue
        await queued(gid, () => renew(gid)).catch(() => {})
      }
    },
    // Renews this device's keys in the group now.
    async rotateNow(gid: string) {
      if (!groups.has(gid) || stopped) return
      await queued(gid, () => renew(gid))
    },
    // A message of the group's current epoch failed to open; past three in a row it joins again.
    noteDecrypt(gid: string, ok: boolean) {
      const g = groups.get(gid)
      if (!g) return
      g.failures = ok ? 0 : g.failures + 1
      if (g.failures > DECRYPT_FAILURES) {
        g.failures = 0
        void handle.resync(gid).catch(() => {})
      }
    },
    async leave(gid: string) {
      await ds.leave(gid)
      await mls.drop(gid)
      forget(gid)
    },
    paused: (gid: string) => groups.get(gid)?.state === 'paused',
    status: (gid: string): GroupStatus | null => {
      const g = groups.get(gid)
      return g ? { epoch: g.epoch, state: g.state } : null
    },
    groupOf(scope: Scope): string | null {
      const [kind, id] = scope.split(':')
      return kind === 'd' ? (dms.get(Number(id)) ?? null) : null
    },
    noteDm(dm: number, gid: string) {
      dms.set(dm, gid)
      deps.dm?.(dm, gid)
    },
  }

  const renew = async (gid: string) => {
    let slot: Slot
    try {
      slot = await ds.selfUpdate(gid)
    } catch {
      return
    }
    await catchUpGroup(gid)
    await commitAt(gid, slot.epoch, slot.refs, true, g => Math.max(g.after, slot.after))
  }

  const topUp = async (usable: number, lastResortAt: number | null) => {
    const { keypackages_per_device: stock, keypackage_days: days } = deps.site().limits
    const now = secs()
    const resort = lastResortAt === null ? false : now - lastResortAt >= LAST_RESORT_SECS
    let need = usable < stock / 2 ? stock - usable : 0
    if (!need && !resort) return
    let last = resort ? (await mls.keyPackages(1, true, now, days))[0] : null
    while (need > 0 || last) {
      const n = Math.max(1, Math.min(need, UPLOAD_MAX))
      const made = await mls.keyPackages(n, false, now, days)
      await ds.uploadKeyPackages(self.device, { keypackages: made, last_resort: last })
      need -= n
      last = null
    }
  }

  return handle
}

export type Sync = ReturnType<typeof sync>
