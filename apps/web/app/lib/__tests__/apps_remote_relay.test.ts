import { expect, test } from 'bun:test'
import { ApiError } from '../api'
import { ops } from '../api/gen'
import type { InstalledApp } from '../apps/installed'
import { remoteSession } from '../apps/remote'
import { remoteAccess } from '../apps/remote_owner'
import { appTemplates } from '../apps/templates'
import { drain, me, summary } from './fixtures'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const target = { origin: 'https://guest.example:8443', app: 42 }
const description = { id: 42, name: 'Shared board', revision: 3, roles: ['Editor'] }
const row = {
  collection: 'cards',
  id: 'c7',
  author: 'sam@home.example',
  created_at: 1,
  updated_at: 2,
  values: { note: 'hello' },
  version: 9,
}
const page = { records: [row], cursor: null, more: false }
const doc = {
  version: 9,
  value: 'hello',
  vector: 'v',
  update: 'u',
  base: 'proof',
  state: 's',
  reset: false,
}
const local: InstalledApp = {
  id: 42,
  server: 'club',
  can_manage: true,
  revision: 4,
  state: 'on',
  definition: { ...appTemplates[0], roles: [{ name: 'Editor' }] },
}
const ownerData = {
  enabled: true,
  revision: 5,
  app_revision: 4,
  pending: 0,
  members: [{ member: 'lee@guest.example', roles: ['Editor'] }],
}
type Request = { path: Record<string, unknown>; body?: unknown; signal: AbortSignal }
function setup() {
  const clock = testClock(1900000000000)
  const owner = testAccount('sam', 'https://home.example')
  owner.store.setState(s => ({
    guest: false,
    streamer: false,
    settings: { ...s.settings, workspace_apps: true, apps_remote: true, fed: true },
    me: me('sam', { servers: [summary('club', { creator: 'sam' })] }),
  }))
  const calls: { op: unknown; req: Request }[] = []
  const replies: unknown[] = []
  owner.api.call = (async (op: unknown, req: Request) => {
    if (!op) throw new Error('Missing generated operation')
    calls.push({ op, req })
    const answer = replies.shift()
    if (answer instanceof Error) throw answer
    return answer
  }) as typeof owner.api.call
  const remote = own(remoteSession(owner, target), client => client.close())
  const reply = (data: unknown, pushes: unknown[] = [], expires_at = clock.now() + 300000) => ({
    data,
    expires_at,
    pushes,
  })
  return {
    owner,
    clock,
    remote,
    calls,
    replies,
    reply,
    view: remote.store.getState,
    async open() {
      replies.push(reply(description))
      await remote.open()
      expect(remote.store.getState().app).toEqual(description)
    },
  }
}

test('remote owner reads and confirmations are local, revision-bound and single-use', async () => {
  const { owner, calls, replies } = setup()
  const client = remoteAccess(owner, local)
  const stop = new AbortController()
  replies.push(ownerData, { ...ownerData, revision: 6, members: [], pending: 1 })
  const before = await client.read(stop.signal)
  const change = { op: 'revoke' as const, member: 'lee@guest.example' }
  const next = await client.change(before, change, stop.signal)
  expect(calls[0].op).toBe(ops.app_remote_access)
  expect(calls[1].op).toBe(ops.app_remote_manage)
  expect(calls[1].req).toMatchObject({
    path: { app: 42 },
    body: { enabled: true, revision: 5, app_revision: 4, members: [] },
  })
  expect(next.pending).toBe(1)
  await expect(client.change(before, change, stop.signal)).rejects.toThrow()
  expect(calls).toHaveLength(2)
})

test('owner changes and stale app responses discard an in-flight roster', async () => {
  const { owner, calls, replies } = setup()
  const client = remoteAccess(owner, local)
  const stop = new AbortController()
  replies.push({ ...ownerData, app_revision: 5 })
  await expect(client.read(stop.signal)).rejects.toThrow()
  const pending = Promise.withResolvers<unknown>()
  replies.push(pending.promise)
  const read = client.read(stop.signal)
  owner.store.setState({ me: me('sam', { servers: [summary('club', { creator: 'other' })] }) })
  pending.resolve(ownerData)
  await expect(read).rejects.toThrow()
  await expect(client.read(stop.signal)).rejects.toThrow()
  expect(calls).toHaveLength(2)
})

test('all remote operations share one local endpoint even when a local app has the same number', async () => {
  const s = setup()
  await s.open()
  const r = s.remote
  s.replies.push(
    s.reply(page),
    s.reply({ ids: {}, records: [{ ...row, version: 10 }] }),
    s.reply({ result: 'proposed', writes: 1, confirmed: false, revision: 3 }),
    s.reply({ result: 'done', writes: 1, confirmed: true, revision: 3 }),
    s.reply({ ok: true }),
    s.reply(doc),
    s.reply({ ...doc, version: 10, value: 'updated', base: 'fresh' }),
    s.reply({ signals: [] })
  )
  const query = { collection: 'cards', limit: 10, q: 'hello' }
  const write = { op: 'update' as const, id: 'c7', version: 9, values: { note: 'updated' } }
  expect(await r.query(42, query)).toEqual(page)
  await r.write('cards', write)
  await r.run('review', { status: 'yes' }, false, row)
  await r.run('review', { status: 'yes' }, true, row)
  await r.send('typing', { active: true })
  const first = await r.document('c7', 'note')
  const saved = await r.edit('c7', 'note', 'text', first.version, 'updated', first.base)
  expect(saved.version).toBe(10)
  await r.refresh()
  expect(s.calls.map(c => c.req.path.method)).toEqual([
    'open',
    'page',
    'write',
    'run',
    'run',
    'signal',
    'doc_state',
    'doc_edit',
    'subscribe',
  ])
  for (const { op, req } of s.calls) {
    expect(op).toBe(ops.remote_app_call)
    expect(req.body).toMatchObject(target)
    expect(Object.keys(req.body as object).sort()).toEqual(['app', 'input', 'origin'])
    expect(req).not.toHaveProperty('headers')
  }
  expect(s.calls[0].req.body).toEqual({ ...target, input: {} })
  expect(s.calls[2].req.body).toEqual({ ...target, input: { writes: [write] } })
  expect(s.calls[3].req.body).toMatchObject({
    input: { record: 'c7', version: 9, revision: 3, dry_run: true, confirmed: false },
  })
  expect(s.calls[4].req.body).toMatchObject({
    input: { record: 'c7', version: 9, revision: 3, dry_run: false, confirmed: true },
  })
  expect(s.calls[7].req.body).toEqual({
    ...target,
    input: { field: 'note', rec: 'c7', version: 9, value: 'updated', base: 'proof' },
  })
  expect(() => r.query(10, query)).toThrow()
  expect(s.calls).toHaveLength(9)
})

test('renewal is serialized, consumes only reload hints and only runs in an active view', async () => {
  const s = setup()
  await s.open()
  const hold = Promise.withResolvers<unknown>()
  s.replies.push(hold.promise, s.reply({ signals: [] }, [{ reload: true }], s.clock.now() + 320000))
  const query = s.remote.query(42, { collection: 'cards' })
  s.clock.advance(20000)
  await drain()
  expect(s.calls).toHaveLength(2)
  hold.resolve(s.reply(page, [], s.view().expires))
  await query
  await drain()
  expect(s.calls[2].req.path).toEqual({ method: 'subscribe' })
  expect(s.view().invalidated).toBe(1)
  s.remote.visibility(false)
  s.clock.advance(40000)
  await drain()
  expect(s.view().app).toBeNull()
  expect(s.calls).toHaveLength(3)
  s.replies.push(s.reply({ signals: [] }))
  s.remote.visibility(true)
  await drain()
  expect(s.view().app).toEqual(description)
  s.remote.close()
  s.clock.advance(900000)
  await drain()
  expect(s.calls).toHaveLength(4)
})

test('a hidden lease expires without a new open or any renewal', async () => {
  const s = setup()
  await s.open()
  s.remote.visibility(false)
  s.clock.advance(300001)
  s.remote.visibility(true)
  await drain()
  expect(s.remote.signal.aborted).toBe(true)
  expect(s.calls).toHaveLength(1)
  expect(s.view().app).toBeNull()
})

test('a changed sign-in aborts outstanding calls and the old reply cannot repopulate the view', async () => {
  const s = setup()
  await s.open()
  const late = Promise.withResolvers<unknown>()
  s.replies.push(late.promise)
  const pending = s.remote.query(42, { collection: 'cards' })
  await drain()
  s.owner.lifetime.endSession()
  expect(s.calls[1].req.signal.aborted).toBe(true)
  late.resolve(s.reply(page))
  await expect(pending).rejects.toThrow()
  expect(s.view().app).toBeNull()
  expect(() => s.remote.send('poke', {})).toThrow()
})

test('removing a site gate stops all calls, including the pending event subscription', async () => {
  const s = setup()
  await s.open()
  const late = Promise.withResolvers<unknown>()
  s.replies.push(late.promise)
  s.remote.listen(true)
  await drain()
  s.owner.store.setState(prev => ({ settings: { ...prev.settings, apps_remote: false } }))
  late.resolve(
    s.reply({ signals: [{ id: '1', from: 'someone', name: 'ping', values: { text: 'private' } }] })
  )
  await drain()
  expect(s.calls[1].req.signal.aborted).toBe(true)
  expect(s.view().events).toHaveLength(0)
  expect(s.view().app).toBeNull()
})

test('a revoked lease removes all remote signals and never silently reconnects', async () => {
  const s = setup()
  await s.open()
  s.replies.push(
    s.reply({ signals: [{ id: '1', from: 'bea', name: 'ping', values: { x: 'hi' } }] }),
    new ApiError('gone', 404)
  )
  s.remote.listen(true)
  await drain()
  expect(s.view().events).toHaveLength(1)
  s.clock.advance(3000)
  await drain()
  expect(s.view().events).toHaveLength(0)
  expect(s.view().app).toBeNull()
  s.clock.advance(600000)
  await drain()
  expect(s.calls).toHaveLength(3)
})

test('an invalidated identity or a content-bearing push closes the remote view', async () => {
  const s = setup()
  s.replies.push(s.reply({ ...description, id: 77 }))
  await s.remote.open()
  expect(s.view().app).toBeNull()
  const fresh = remoteSession(s.owner, target)
  s.replies.push(s.reply(description), s.reply({ signals: [] }, [{ reload: true, records: [row] }]))
  await fresh.open()
  await fresh.refresh()
  expect(fresh.store.getState().app).toBeNull()
  expect(fresh.signal.aborted).toBe(true)
})

test('a rejected remote edit is never retried or sent as a local record write', async () => {
  const s = setup()
  await s.open()
  s.replies.push(new ApiError('version conflict', 409))
  await expect(s.remote.edit('c7', 'note', 'text', 9, 'updated', 'old')).rejects.toThrow('review')
  expect(s.calls).toHaveLength(2)
  expect(s.view().app).toEqual(description)
})

test('action approval cannot change the arguments, record or generation and cannot be replayed', async () => {
  const s = setup()
  await s.open()
  const args = { vote: 'yes' }
  const preview = { revision: 3, confirmed: false, writes: 1, result: null }
  s.replies.push(
    s.reply(preview),
    s.reply(preview),
    s.reply(preview),
    s.reply({ ...preview, confirmed: true })
  )
  expect(() => s.remote.run('vote', args, true, row)).toThrow()
  await s.remote.run('vote', args, false, row)
  expect(() => s.remote.run('vote', { vote: 'no' }, true, row)).toThrow()
  await s.remote.run('vote', args, false, row)
  expect(() => s.remote.run('vote', args, true, { ...row, version: 10 })).toThrow()
  await s.remote.run('vote', args, false, row)
  await s.remote.run('vote', args, true, row)
  expect(() => s.remote.run('vote', args, true, row)).toThrow()
  expect(s.calls).toHaveLength(5)
})
