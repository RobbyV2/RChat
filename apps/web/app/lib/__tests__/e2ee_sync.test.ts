import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { hybrid } from './fixtures/hybrid_keys'
import type { GroupView, Handshake } from '../api/gen'
import { b64u, hex } from '../e2ee/bytes'
import { encodeRChatGroup, type RChatGroupFields } from '../e2ee/certs'
import { engine, nextLeafMap, type EngineDeps, type MemberLeaf } from '../e2ee/engine'
import { directoryTrust, type Holds } from '../e2ee/leaf_policy'
import type { StagedCommit } from '../e2ee/mls_client'
import { localKeys, openStore, readGroup, wipe } from '../e2ee/storage'
import { sync, type Progress, type SyncApi, type SyncDeps } from '../e2ee/sync'
import { E2EE_MODULE, type E2eeWasm } from '../e2ee/wasm'
import { built } from './helpers/perms'

const DS = b64u(hybrid.getPublicKey(new Uint8Array(32).fill(3)))
const SPACE = 'ab'.repeat(16)
const ME = {
  username: 'alice',
  device: 'a1'.repeat(16),
  signaturePub: b64u(hybrid.getPublicKey(new Uint8Array(32).fill(1))),
}

const binding = (o: Partial<RChatGroupFields> = {}): RChatGroupFields => ({
  instance: 'chat.example.com',
  audience: 1,
  spaceId: SPACE,
  generation: 1,
  compliance: false,
  public: false,
  complianceKey: '',
  ...o,
})

const gidOf = (n: number) => n.toString(16).padStart(32, '0')

const refused = (status: number, data: Record<string, unknown> = {}) =>
  Object.assign(new Error(String(data.error ?? status)), { status, data })

const staged = (o: Partial<StagedCommit> = {}): StagedCommit => ({
  epoch: 0,
  added: [],
  updated: [],
  removed: [],
  committer: 0,
  path: false,
  by_value: [],
  refs: [],
  removes_by_value: [],
  ...o,
})

// A delivery service of one log per group. Handshake data is `p:<ref>` or `c:<epoch>`.
const ds = () => {
  let id = 0
  const groups = new Map<string, { epoch: number; log: Handshake[]; pruned: number }>()
  const calls: { commit: { gid: string; refs: string[] }[]; external: string[]; reads: string[] } =
    {
      commit: [],
      external: [],
      reads: [],
    }
  const answers: (Error | null)[] = []
  const problems: { gid: string; kind: string }[] = []
  const log = (gid: string, kind: string, data: string, epoch: number) => {
    const g = groups.get(gid)!
    id += 1
    g.log.push({ id, epoch, kind, data, sender: 'ds', proposal_ref: null, created_at: 1_000 + id })
    return id
  }
  const add = (gid: string) => {
    groups.set(gid, { epoch: 0, log: [], pruned: 0 })
    return {
      proposal: (ref: string) => log(gid, 'proposal', `p:${ref}`, groups.get(gid)!.epoch),
      commit: (refs: string[] = []) => {
        const g = groups.get(gid)!
        const n = log(gid, 'commit', `c:${g.epoch}:${refs.join(',')}`, g.epoch)
        g.epoch += 1
        return n
      },
      prune: () => {
        const g = groups.get(gid)!
        g.pruned = id
        g.log = []
      },
      get epoch() {
        return groups.get(gid)!.epoch
      },
    }
  }
  const view = (gid: string): GroupView => ({
    id: gid,
    space_id: SPACE,
    audience: 'dm',
    generation: 1,
    dm_id: 7,
    dm_users: ['alice', 'bob'],
    state: 'live',
    epoch: groups.get(gid)?.epoch ?? 0,
    leaves: 2,
    guests: 0,
    compliance: false,
    pending_for_me: false,
    removal_pending: false,
  })
  const api: SyncApi = {
    group: async gid => view(gid),
    handshakes: async (gid, after) => {
      calls.reads.push(gid)
      const g = groups.get(gid)!
      if (after > 0 && after < g.pruned) throw refused(410, { error: 'Log pruned' })
      return g.log.filter(h => h.id > after).slice(0, 50)
    },
    welcomes: async () => [],
    deleteWelcome: async () => ({}),
    tree: async () => new Uint8Array(4),
    groupInfo: async gid => {
      const epoch = groups.get(gid)!.epoch
      return { epoch, group_info: `gi:${epoch}`, tree: 't' }
    },
    createGroup: async () => ({}),
    commit: async (gid, body) => {
      calls.commit.push({ gid, refs: body.refs })
      const answer = answers.shift()
      if (answer) throw answer
      const g = groups.get(gid)!
      if (body.epoch !== g.epoch) throw refused(409, { error: 'Stale epoch', epoch: g.epoch })
      const n = log(gid, 'commit', 'own', g.epoch)
      g.epoch += 1
      return { epoch: g.epoch, id: n }
    },
    externalCommit: async gid => {
      calls.external.push(gid)
      const g = groups.get(gid)!
      const n = log(gid, 'external', 'own', g.epoch)
      g.epoch += 1
      return { epoch: g.epoch, id: n, leaf: 1 }
    },
    selfUpdate: async gid => ({ epoch: groups.get(gid)!.epoch, after: id, refs: [] }),
    leave: async () => ({}),
    problem: async (gid, body) => {
      problems.push({ gid, kind: body.kind })
      return {}
    },
    directory: async () => null,
    me: async () => ({ account: null, backup: null, device: null }),
    uploadKeyPackages: async (_id, body) => ({ count: body.keypackages.length }),
  }
  return { api, add, calls, answers, problems, groups }
}

// The device's engine, with the group's epoch and its stored proposals.
const device = (added: Record<string, MemberLeaf[]> = {}) => {
  const groups = new Map<string, { epoch: number; proposals: string[] }>()
  const joining = new Map<string, number>()
  const committed: string[][] = []
  const merges: { gid: string; after: number }[] = []
  const ext = hex(encodeRChatGroup(binding()))
  const mls: SyncDeps['mls'] = {
    groups: async () => [],
    create: async () => ({ groupInfo: 'gi', tree: 't' }),
    keep: async gid => {
      groups.set(gid, groups.get(gid) ?? { epoch: 0, proposals: [] })
      return groups.get(gid)!.epoch
    },
    stage: async (gid, data) => {
      const g = groups.get(gid)
      if (!g) throw new Error('Unknown group')
      const [kind, at, refs] = data.split(':')
      if (kind === 'p') {
        g.proposals.push(at)
        return { kind: 'proposal', ref: at }
      }
      if (Number(at) !== g.epoch) throw new Error('Wrong epoch')
      return {
        kind: 'commit',
        staged: staged({ epoch: g.epoch, added: added[refs ?? ''] ?? [] }),
        leaves: [],
      }
    },
    merge: async (gid, _at, after) => {
      const g = groups.get(gid)!
      merges.push({ gid, after })
      g.epoch += 1
      g.proposals = []
      return g.epoch
    },
    discard: async () => {},
    commit: async (gid, refs) => {
      const g = groups.get(gid)!
      if (!refs.every(r => g.proposals.includes(r))) throw new Error('Unknown proposal')
      committed.push(refs)
      return { commit: 'own', groupInfo: 'gi', welcome: null, staged: staged() }
    },
    confirm: async gid => {
      const g = groups.get(gid) ?? { epoch: -1, proposals: [] }
      g.epoch = (joining.get(gid) ?? g.epoch) + 1
      joining.delete(gid)
      g.proposals = []
      groups.set(gid, g)
      return g.epoch
    },
    joinWelcome: async () => ({ gid: '', ext, externalSenders: [], leaves: [] }),
    externalJoin: async (gid, info) => {
      joining.set(gid, Number(info.split(':')[1]))
      return { commit: 'join', groupInfo: 'gi', welcome: null, staged: staged() }
    },
    members: async () => [],
    binding: async () => ({
      ext,
      externalSenders: [hex(hybrid.getPublicKey(new Uint8Array(32).fill(3)))],
    }),
    drop: async gid => {
      groups.delete(gid)
    },
    keyPackages: async (n, lastResort) =>
      Array.from({ length: n }, (_, i) => `kp${lastResort ? 'L' : i}`),
  }
  return { mls, groups, committed, merges }
}

const world = (o: { added?: Record<string, MemberLeaf[]>; dsKey?: string } = {}) => {
  let dsKey = o.dsKey ?? DS
  let refreshed = 0
  const d = ds()
  const dev = device(o.added)
  const waits: number[] = []
  const holds: Holds[] = []
  const progress: (Progress | null)[] = []
  let now = 10_000_000
  const s = sync({
    ds: d.api,
    mls: dev.mls,
    self: ME,
    site: () => ({
      host: 'chat.example.com',
      dsKey,
      complianceKey: null,
      limits: {
        catchup_max_mib: 64,
        keypackages_per_device: 32,
        keypackage_days: 56,
        key_retention_days: 30,
      },
    }),
    trust: directoryTrust,
    now: () => now,
    wait: async ms => {
      waits.push(ms)
    },
    random: () => 0.5,
    holds: (_gid, h) => holds.push(h),
    progress: p => progress.push(p),
    refreshSite: async () => {
      refreshed += 1
      dsKey = DS
    },
  })
  // A group this device kept at `epoch`, having read the log up to `after`.
  const held = async (gid: string, epoch: number, after: number, at = 0) => {
    dev.groups.set(gid, { epoch, proposals: [] })
    dev.mls.groups = async () => [
      ...(await Promise.resolve([])),
      ...[...dev.groups.keys()].map(g => ({
        gid: g,
        epoch: dev.groups.get(g)!.epoch,
        after: g === gid ? after : 0,
        at: g === gid ? at : 0,
        ownAt: null,
      })),
    ]
  }
  return {
    d,
    dev,
    s,
    waits,
    holds,
    progress,
    held,
    refreshed: () => refreshed,
    tick: (ms: number) => {
      now += ms
    },
  }
}

describe('group sync', () => {
  test('processes a log of 20 commits in order', async () => {
    const w = world()
    const g = w.d.add(gidOf(1))
    for (let i = 0; i < 20; i++) g.commit()
    await w.held(gidOf(1), 0, 0)
    await w.s.start()
    await w.s.onHandshake({ group: gidOf(1), id: 20 })
    expect(w.dev.groups.get(gidOf(1))!.epoch).toBe(20)
    expect(w.dev.merges.map(m => m.after)).toEqual(Array.from({ length: 20 }, (_, i) => i + 1))
    expect(w.s.status(gidOf(1))).toEqual({ epoch: 20, state: 'live' })
  })

  test('a commit request commits exactly the proposals it names', async () => {
    const w = world()
    const g = w.d.add(gidOf(1))
    for (const r of ['r1', 'r2', 'r3']) g.proposal(r)
    await w.held(gidOf(1), 0, 0)
    await w.s.start()
    const ok = await w.s.onCommitRequest({
      group: gidOf(1),
      epoch: 0,
      refs: ['r1', 'r3'],
      reason: 'add',
      device_id: ME.device,
    })
    expect(ok).toBe(true)
    expect(w.dev.committed).toEqual([['r1', 'r3']])
    expect(w.d.calls.commit).toEqual([{ gid: gidOf(1), refs: ['r1', 'r3'] }])
    expect(w.s.status(gidOf(1))?.epoch).toBe(1)
    const other = await w.s.onCommitRequest({
      group: gidOf(1),
      epoch: 1,
      refs: [],
      reason: 'add',
      device_id: 'b2'.repeat(16),
    })
    expect(other).toBe(false)
  })

  test('a conflict is read and tried again; a refusal stops', async () => {
    const w = world()
    const g = w.d.add(gidOf(1))
    g.proposal('r1')
    await w.held(gidOf(1), 0, 0)
    await w.s.start()
    w.d.answers.push(refused(409, { error: 'Proposals changed', after: 1 }))
    const ask = { group: gidOf(1), epoch: 0, refs: ['r1'], reason: 'remove', device_id: ME.device }
    expect(await w.s.onCommitRequest(ask)).toBe(true)
    expect(w.d.calls.commit.length).toBe(2)
    expect(w.waits.length).toBe(1)
    expect(w.waits[0]).toBeGreaterThanOrEqual(125)
    expect(w.waits[0]).toBeLessThanOrEqual(2_000)
    g.proposal('r2')
    w.d.answers.push(refused(400, { error: 'Invalid commit' }))
    expect(await w.s.onCommitRequest({ ...ask, epoch: 1, refs: ['r2'] })).toBe(false)
    expect(w.d.calls.commit.length).toBe(3)
    expect(w.s.status(gidOf(1))?.epoch).toBe(1)
  })

  test('a commit request for an epoch that moved on is left to the next request', async () => {
    const w = world()
    const g = w.d.add(gidOf(1))
    g.proposal('r1')
    g.commit(['r1'])
    await w.held(gidOf(1), 0, 0)
    await w.s.start()
    const ask = { group: gidOf(1), epoch: 0, refs: ['r1'], reason: 'add', device_id: ME.device }
    expect(await w.s.onCommitRequest(ask)).toBe(false)
    expect(w.d.calls.commit).toEqual([])
    expect(w.s.status(gidOf(1))?.epoch).toBe(1)
  })

  test('rolled_back_state_resyncs_without_alarm', async () => {
    const w = world()
    const g = w.d.add(gidOf(1))
    for (let i = 0; i < 5; i++) g.commit()
    // The device's storage came back from an older epoch than the log it last read.
    await w.held(gidOf(1), 2, 4)
    await w.s.start()
    await w.s.onHandshake({ group: gidOf(1), id: 5 })
    expect(w.d.calls.external).toEqual([gidOf(1)])
    expect(w.s.status(gidOf(1))).toEqual({ epoch: g.epoch, state: 'live' })
    expect(w.holds.flatMap(h => h.ownUnapproved)).toEqual([])
    expect(w.dev.committed).toEqual([])
  })

  test('return_after_retention_resyncs_group_by_group', async () => {
    const w = world()
    const metas = Array.from({ length: 80 }, (_, i) => {
      const gid = gidOf(i + 1)
      const g = w.d.add(gid)
      g.commit()
      const after = g.commit()
      g.commit()
      if (i % 4 === 0) g.prune()
      w.dev.groups.set(gid, { epoch: 1, proposals: [] })
      return { gid, epoch: 1, after: after - 1, at: i, ownAt: null }
    })
    w.dev.mls.groups = async () => metas
    await w.s.start()
    const seen: Progress[] = []
    for await (const p of w.s.catchUp()) seen.push(p)
    expect(seen.length).toBe(81)
    expect(seen[80]).toEqual({ done: 80, total: 80 })
    const firstReads = [...new Set(w.d.calls.reads)]
    expect(firstReads).toEqual(metas.map(m => m.gid).reverse())
    const pruned = metas.filter((_, i) => i % 4 === 0).map(m => m.gid)
    expect([...w.d.calls.external].sort()).toEqual([...pruned].sort())
    expect(w.progress.at(-1)).toBeNull()
    for (const m of metas) expect(w.s.status(m.gid)?.state).toBe('live')
  })

  test('three_failed_decrypts_resync', async () => {
    const w = world()
    w.d.add(gidOf(1))
    await w.held(gidOf(1), 0, 0)
    await w.s.start()
    for (let i = 0; i < 3; i++) w.s.noteDecrypt(gidOf(1), false)
    w.s.noteDecrypt(gidOf(1), true)
    for (let i = 0; i < 3; i++) w.s.noteDecrypt(gidOf(1), false)
    expect(w.d.calls.external).toEqual([])
    w.s.noteDecrypt(gidOf(1), false)
    await w.s.resync(gidOf(1)).catch(() => {})
    expect(w.d.calls.external.length).toBe(2)
  })

  test('a leaf the policy refuses pauses the group and is reported', async () => {
    const carol: MemberLeaf = {
      index: 2,
      kind: 'd',
      username: 'carol',
      device_id: 'c3'.repeat(16),
      signature_pub: '00'.repeat(32),
    }
    const w = world({ added: { carol: [carol] } })
    const g = w.d.add(gidOf(1))
    g.commit(['carol'])
    await w.held(gidOf(1), 0, 0)
    await w.s.start()
    await w.s.onHandshake({ group: gidOf(1), id: 1 })
    expect(w.s.status(gidOf(1))).toEqual({ epoch: 0, state: 'paused' })
    expect(w.s.paused(gidOf(1))).toBe(true)
    expect(w.dev.merges).toEqual([])
    expect(w.d.problems).toEqual([{ gid: gidOf(1), kind: 'policy' }])
  })

  test('a create request sets the group up bound to its space, or drops it when taken', async () => {
    const w = world()
    w.d.add(gidOf(1))
    w.d.add(gidOf(2))
    await w.s.start()
    const ev = {
      space: SPACE,
      audience: 'dm',
      compliance: false,
      public: false,
      device_id: ME.device,
    }
    expect(await w.s.onCreateRequest({ ...ev, group: gidOf(1) })).toBe(true)
    expect(w.s.status(gidOf(1))).toEqual({ epoch: 0, state: 'live' })
    w.d.api.createGroup = async () => {
      throw refused(409)
    }
    expect(await w.s.onCreateRequest({ ...ev, group: gidOf(2) })).toBe(false)
    expect(w.s.status(gidOf(2))).toBeNull()
    expect(w.dev.groups.has(gidOf(2))).toBe(false)
  })

  test('a held delivery key of another suite is read again before a group is made', async () => {
    const w = world({ dsKey: b64u(new Uint8Array(32).fill(3)) })
    const made: string[] = []
    const create = w.dev.mls.create
    w.dev.mls.create = async (gid, ext, dsKey) => {
      made.push(dsKey)
      return create(gid, ext, dsKey)
    }
    w.d.add(gidOf(1))
    await w.s.start()
    const ev = {
      space: SPACE,
      audience: 'dm',
      compliance: false,
      public: false,
      device_id: ME.device,
    }
    expect(await w.s.onCreateRequest({ ...ev, group: gidOf(1) })).toBe(true)
    expect(w.refreshed()).toBe(1)
    expect(made).toEqual([DS])
    expect(w.s.status(gidOf(1))).toEqual({ epoch: 0, state: 'live' })
  })

  test('KeyPackages are topped up below half the stock, the last-resort one at two weeks', async () => {
    const w = world()
    const sent: { keypackages: string[]; last_resort?: string | null }[] = []
    w.d.api.uploadKeyPackages = async (_id, body) => {
      sent.push(body)
      return { count: 0 }
    }
    w.d.api.me = async () => ({
      account: null,
      backup: null,
      device: { id: ME.device, state: 'active', keypackages: 20, last_resort_at: 10_000 },
    })
    await w.s.topUp()
    expect(sent).toEqual([])
    w.d.api.me = async () => ({
      account: null,
      backup: null,
      device: {
        id: ME.device,
        state: 'active',
        keypackages: 10,
        last_resort_at: 10_000 - 15 * 86_400,
      },
    })
    await w.s.topUp()
    expect(sent.map(b => [b.keypackages.length, b.last_resort ?? null])).toEqual([[22, 'kpL']])
    await w.s.onKeyPackagesLow({ device_id: 'b2'.repeat(16), count: 0 })
    expect(sent.length).toBe(1)
  })

  test('self-updates fall due a week after the last own commit, within the next hour', async () => {
    const w = world()
    w.d.add(gidOf(1))
    await w.held(gidOf(1), 0, 0, 1_000)
    await w.s.start()
    expect(w.s.selfUpdateDue(gidOf(1))).toBe(1_000 + 7 * 86_400 + 1_800)
  })
})

const realWasm = async () => {
  const module = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  module.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
  return module
}
let scopes = 0
const realEngine = async (username: string) => {
  const scope = `sync_${(scopes += 1)}`
  const deps: EngineDeps = { wasm: realWasm, open: openStore, wipe }
  const e = engine(deps)
  await e.start(scope, true)
  const info = await e.newDevice(username, false)
  return { e, info, scope, deps }
}
const sealedGroup = async (scope: string, gid: string) => {
  const db = await openStore(scope)
  const keys = await localKeys(db)
  const rec = await readGroup(db, keys.wrap, gid)
  db.close()
  return rec
}

describe('the engine keeps merges', () => {
  test('merge_writes_exports_and_leaf_changes', async () => {
    const a = await realEngine('alice')
    const b = await realEngine('bob')
    const gid = 'ab'.repeat(16)
    const made = await a.e.create(gid, hex(encodeRChatGroup(binding())), DS)
    expect(await a.e.keep(gid, 100, 0)).toBe(0)
    const join = await b.e.externalJoin(gid, made.groupInfo, made.tree)
    const read = await a.e.stage(gid, join.commit)
    expect(read.kind).toBe('commit')
    expect(await a.e.merge(gid, 200, 7)).toBe(1)
    expect(await b.e.confirm(gid, 200, 7)).toBe(1)
    const ra = await sealedGroup(a.scope, gid)
    const rb = await sealedGroup(b.scope, gid)
    expect(ra?.exports.map(x => [x.epoch, x.start, x.end])).toEqual([
      [0, 100, 200],
      [1, 200, null],
    ])
    expect(rb?.exports.map(x => [x.epoch, x.start, x.end])).toEqual([[1, 200, null]])
    expect(ra?.exports[1].content).toEqual(rb!.exports[0].content)
    expect(ra?.exports[1].call).toEqual(rb!.exports[0].call)
    expect(ra?.leafMap.map(l => [l.leaf, l.device, l.signaturePub, l.from, l.to])).toEqual([
      [0, a.info.id, a.info.signaturePub, 0, null],
      [1, b.info.id, b.info.signaturePub, 1, null],
    ])
    expect(await a.e.groups()).toEqual([{ gid, epoch: 1, after: 7, at: 200, ownAt: null }])
    expect(await b.e.groups()).toEqual([{ gid, epoch: 1, after: 7, at: 200, ownAt: 200 }])
    // After a restart the device reads the next commit from what it kept.
    await a.e.close()
    const again = engine(a.deps)
    await again.start(a.scope, true)
    const update = await b.e.commit(gid, [], true)
    expect(await b.e.confirm(gid, 300, 8)).toBe(2)
    expect((await again.stage(gid, update.commit)).kind).toBe('commit')
    expect(await again.merge(gid, 300, 8)).toBe(2)
    const after = await sealedGroup(a.scope, gid)
    expect(after?.exports.at(-1)?.content).toEqual(
      (await sealedGroup(b.scope, gid))!.exports.at(-1)!.content
    )
  })

  test('the leaf map closes an interval when its leaf changes hands', () => {
    const leaf = (index: number, device: string, key: string): MemberLeaf => ({
      index,
      kind: 'd',
      username: 'u',
      device_id: device,
      signature_pub: key,
    })
    const k1 = '01'.repeat(32)
    const k2 = '02'.repeat(32)
    const first = nextLeafMap([], [leaf(0, 'd0', k1), { ...leaf(1, '-', k2), kind: 'g' }], 0)
    expect(first.map(i => [i.leaf, i.device, i.from, i.to])).toEqual([[0, 'd0', 0, null]])
    const second = nextLeafMap(first, [leaf(0, 'd1', k2)], 3)
    expect(second.map(i => [i.leaf, i.device, i.from, i.to])).toEqual([
      [0, 'd0', 0, 2],
      [0, 'd1', 3, null],
    ])
  })
})
