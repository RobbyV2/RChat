import { expect, test } from 'bun:test'
import { serveCommand, type CommandJob, type RoleJob } from '../p2p/command_port'
import { CANT_TEXT } from '../p2p/flows'
import { PeerWorkers } from '../p2p/peer_workers'
import { Hub, ManualClock, eventually, makeMember } from './p2p_server_net'

test('queued server commands read the last committed register and channel order', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('Home')
  const [one, two] = await Promise.all([
    servers.addChannel(room, 'First'),
    servers.addChannel(room, 'Second'),
  ])
  const first = servers.sumOf(room).channels[one]
  const second = servers.sumOf(room).channels[two]
  expect(second.pos).toBe(first.pos + 1)
  await Promise.all([
    servers.emitter.setName(room, 'Garden'),
    servers.emitter.setHistory(room, 'joined'),
    servers.emitter.setSystem(room, { ch: one, join: true, leave: false }),
    servers.emitter.setFeatures(room, { typing: false }),
    servers.emitter.setFeatures(room, { reactions: false }),
    servers.emitter.editChannel(room, one, { name: 'New', topic: 'Combined' }),
    servers.emitter.editChannel(room, one, { disappear_seconds: 300 }),
  ])
  const s = servers.sumOf(room)
  expect(s.settings).toMatchObject({
    name: 'Garden',
    history: 'joined',
    system: { ch: one, join: true, leave: false },
  })
  expect(s.features?.sw).toEqual({ typing: false, reactions: false })
  expect(s.channels[one]).toMatchObject({ name: 'New', topic: 'Combined', disappear_seconds: 300 })
  expect(first.name).toBe('First')
})

test('removing a channel before a queued settings command prevents a stale write', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('Home')
  const ch = await servers.addChannel(room, 'Temporary')
  const removing = servers.emitter.editChannel(room, ch, { gone: true })
  const next = servers.emitter.setChannelFeatures(room, ch, { typing: false })
  await removing
  await expect(next).rejects.toThrow(CANT_TEXT)
  expect(servers.sumOf(room).channelFeatures[ch]).toBeUndefined()
})

test('server changes use private reply ports, retain the room lock and resolve in Rust', async () => {
  const { servers, node } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('Home')
  const jobs: CommandJob<'serverCommand'>[] = []
  const workers = new PeerWorkers(
    () =>
      ({
        postMessage(job: CommandJob<'serverCommand'>, transfer: Transferable[]) {
          expect(transfer).toEqual([job.commandPort])
          jobs.push(job)
        },
        terminate() {},
      }) as unknown as Worker
  )
  Object.assign(node, { workers })
  const first = servers.emitter.setName(room, '  Garden ')
  const second = servers.emitter.setHistory(room, 'joined')
  await eventually(() => jobs.length > 0, 'rename reached the worker')
  expect(jobs).toHaveLength(1)
  expect(jobs[0].request.op).toBe('setName')
  expect(jobs[0].facts.current?.name).toBe('Home')
  await serveCommand(jobs[0])
  await first
  await eventually(() => jobs.length > 1, 'history request reached the worker')
  expect(jobs[1].commandPort).not.toBe(jobs[0].commandPort)
  expect(jobs[1].request.op).toBe('setHistory')
  expect(jobs[1].facts.current?.name).toBe('Garden')
  await serveCommand(jobs[1])
  await second
  expect(servers.sumOf(room).settings).toMatchObject({ name: 'Garden', history: 'joined' })
})

test('concurrent rooms can finish in either order and losing a worker retries only resolution', async () => {
  const jobs: CommandJob[] = []
  let started = 0
  let stopped = 0
  const worker = {
    postMessage(job: CommandJob) {
      jobs.push(job)
    },
    terminate() {
      stopped++
    },
  } as unknown as Worker
  const workers = new PeerWorkers(() => {
    started++
    return worker
  })
  const facts = { owner: false, admins: false, perms: 0, nameMax: 5 }
  const first = workers.command('serverCommand', { op: 'setName', name: '  Garden ' }, facts)
  const second = workers.command('serverCommand', { op: 'setRoleMemory', memory: true }, facts)
  expect(jobs).toHaveLength(2)
  expect(started).toBe(1)
  await serveCommand(jobs[1])
  expect(await second).toEqual({ Err: 'permission' })
  expect(stopped).toBe(0)
  worker.onerror?.(new Event('error') as ErrorEvent)
  expect(await first).toEqual({ Ok: { kind: 'settings', body: { name: 'Garde' } } })
  expect(stopped).toBe(1)
  await serveCommand(jobs[0])
  expect(
    await workers.command('serverCommand', { op: 'setRoleMemory', memory: true }, facts)
  ).toEqual({
    Err: 'permission',
  })
  expect(started).toBe(1)
})

test('stopping a server while a worker is planning a change cancels the write', async () => {
  const { servers, node } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('Home')
  const jobs: CommandJob[] = []
  Object.assign(node, {
    workers: new PeerWorkers(
      () =>
        ({
          postMessage(job: CommandJob) {
            jobs.push(job)
          },
          terminate() {},
        }) as unknown as Worker
    ),
  })
  const changed = servers.emitter.setName(room, 'Garden')
  await eventually(() => jobs.length > 0, 'pending worker request')
  servers.stop()
  await serveCommand(jobs[0])
  await expect(changed).rejects.toThrow('The session ended')
  expect(servers.sumOf(room).settings?.name).toBe('Home')
})

test('a worker plans category edits and the signed changes for a synced channel in order', async () => {
  const { servers, node } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('Home')
  const jobs: string[] = []
  Object.assign(node, {
    workers: new PeerWorkers(
      () =>
        ({
          postMessage(job: CommandJob) {
            jobs.push(job.method + '.' + job.request.op)
            void serveCommand(job)
          },
          terminate() {},
        }) as unknown as Worker
    ),
  })
  const cat = await servers.categories.createCategory(room, 'Team')
  const channel = await servers.addChannelIn(room, 'plans', cat)
  await servers.categories.editCategory(room, cat, { name: 'Staff' })
  const summary = servers.sumOf(room)
  expect(summary.categories[cat].name).toBe('Staff')
  expect(summary.chcats[channel]).toMatchObject({ cat, sync: true })
  expect(jobs).toEqual([
    'serverLayout.createCategory',
    'serverPermissions.create',
    'serverLayout.editCategory',
  ])
})

function roleWorker() {
  const finished: Promise<void>[] = []
  let stopped = 0
  const worker = {
    postMessage(job: RoleJob) {
      finished.push(serveCommand(job))
    },
    terminate() {
      stopped++
    },
  } as unknown as Worker
  return {
    workers: new PeerWorkers(() => worker),
    finished,
    stopped: () => stopped,
    lose: () => worker.onerror?.(new Event('error') as ErrorEvent),
  }
}

const facts: RoleJob['facts'] = {
  me: 'Alice',
  rank: [100, 'owner'],
  rules: 6,
  perms: 0,
  nameMax: 64,
  step: 10,
}
test('a moderation draft lives in the worker until the device has its final watermark and clock', async () => {
  const host = roleWorker()
  const draft = await host.workers.role(
    { op: 'ban', to: 'Bob', wipe: true, purgeH: 12, seconds: 60 },
    facts
  )
  try {
    expect(host.stopped()).toBe(0)
    expect(draft.plan).toEqual({ Ok: { kind: 'ban', target: 'Bob' } })
    expect(await draft.content({ seen: { device: 47 }, signedMs: 1001 })).toEqual({
      to: 'Bob',
      seen: { device: 47 },
      until: 61001,
      wipe: true,
      purge_h: 12,
    })
  } finally {
    draft.close()
  }
  await Promise.all(host.finished)
  expect(host.stopped()).toBe(1)
})

test('a server role creation crosses the worker and commits exactly once', async () => {
  const { servers, node } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('Home')
  const host = roleWorker()
  Object.assign(node, { workers: host.workers })
  const id = await servers.roles.createRole(room, { name: '  Garden  ', bits: 0, color: null })
  expect(servers.sumOf(room).roles[id].name).toBe('Garden')
  expect(host.finished).toHaveLength(1)
  await Promise.all(host.finished)
  expect(host.stopped()).toBe(1)
})

test('rejected or abandoned moderation drafts release their ports, and worker loss preserves a pending kick', async () => {
  const host = roleWorker()
  const denied = await host.workers.role({ op: 'unban', to: 'Bob', expiry: 200 }, facts)
  expect(denied.plan).toEqual({ Err: 'permission' })
  denied.close()
  const cancelled = await host.workers.role({ op: 'leave' }, facts)
  cancelled.close()
  const pending = await host.workers.role({ op: 'kick', to: 'Bob' }, facts)
  expect(pending.plan).toEqual({ Ok: { kind: 'kick', target: 'Bob' } })
  host.lose()
  try {
    expect(await pending.content({ seen: { device: 39 }, signedMs: 100 })).toEqual({
      to: 'Bob',
      seen: { device: 39 },
    })
  } finally {
    pending.close()
  }
  await Promise.all(host.finished)
  expect(host.stopped()).toBe(3)
})
