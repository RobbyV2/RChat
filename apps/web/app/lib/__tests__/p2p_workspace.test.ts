import { expect, test } from 'bun:test'
import {
  installations,
  project,
  type Installation,
  type WorkspaceEvent,
} from '../p2p/workspace/model'
import { b64u } from '../p2p/canonical'
import { P } from '../p2p/state'
import {
  bodies,
  deliver,
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  restart,
  signed,
  stopMember,
} from './p2p_server_net'

const active = () => true
const card = { title: 'Design notes', status: 'To do' }

test('a room replicates a signed board, preserves it through server edits and isolates ordinary chat', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const room = await a.servers.create('Study group')
  const ch = general(a, room)
  await joinWithCode(clock, a, room, b)
  const owner = a.servers.workspace
  const member = b.servers.workspace
  const install = { op: 'install', template: 'board', ch } as const
  await expect(member.write(room, install, active)).rejects.toThrow('Manage server')
  await owner.write(room, install, active)
  await a.servers.emitter.setName(room, 'Renamed')
  await pump(
    clock,
    () =>
      installations(b.servers.sumOf(room).settings)?.length === 1 &&
      b.servers.sumOf(room).settings?.name === 'Renamed',
    'signed app installed'
  )
  const board = (await member.list(room, active)).apps[0]
  expect(board.template).toBe('board')
  const app = board.id
  const id = await member.write(room, { op: 'create', app, values: card }, active)
  await pump(
    clock,
    async () => !!(await owner.list(room, active)).apps[0]?.rows.length,
    'the card arrives'
  )
  const first = (await owner.list(room, active)).apps[0].rows[0]
  expect(first).toMatchObject({ id, author: b.node.ik, values: card })
  const edit = {
    op: 'edit',
    app,
    id,
    revision: first.revision,
    values: { status: 'Done' },
  } as const
  await expect(owner.write(room, edit, active)).rejects.toThrow('author')
  await member.write(room, edit, active)
  await expect(member.write(room, edit, active)).rejects.toThrow('changed')
  await pump(
    clock,
    async () => (await owner.list(room, active)).apps[0].rows[0]?.values.status === 'Done',
    'the update arrives'
  )
  expect(await bodies(a, room, ch)).toEqual([])
  expect(await bodies(b, room, ch)).toEqual([])
  stopMember(b)
  const again = await restart(hub, b, clock)
  const restored = (await again.servers.workspace.list(room, active)).apps[0].rows[0]
  expect(restored.values).toEqual({ ...card, status: 'Done' })
  await again.servers.workspace.write(
    room,
    { op: 'delete', id, app, revision: restored.revision },
    active
  )
  await pump(
    clock,
    async () => !(await owner.list(room, active)).apps[0].rows.length,
    'the deletion arrives'
  )
}, 60000)

const key = (n: number, bytes = 32) => b64u(new Uint8Array(bytes).fill(n))
const board: Installation = { id: key(1, 8), template: 'board', ch: key(2, 8) }
const base = { a: board.id, ch: board.ch, k: 'w' }
const row = (n: number, body: unknown, author = 'one'): WorkspaceEvent => ({
  id: key(n),
  author,
  ts: n,
  body,
})
const create = row(1, { ...base, v: 1, values: card })
const update = { ...base, rec: create.id, prev: create.id, v: 2 }

test('offline branches converge field by field and a signed deletion dominates all edits', () => {
  const title = row(2, { ...update, values: { title: 'Revised' } })
  const stage = row(3, { ...update, values: { status: 'Doing' } })
  const notes = row(4, { ...update, prev: title.id, v: 3, values: { details: 'note' } })
  const finish = row(5, { ...update, values: { status: 'Done' } })
  const branches = [title, stage, notes, finish, create]
  const result = project(board, branches)
  expect(result).toEqual(project(board, [...branches].reverse()))
  expect(result[0].values).toEqual({ title: 'Revised', details: 'note', status: 'Done' })
  expect(project(board, [row(8, { ...update, k: 'd' }), ...branches])).toEqual([])
})

test('malformed, cross-author, cross-channel and unlinked operations never enter the result', () => {
  const valid = { ...update, values: { title: 'Bad' } }
  const ignored = [
    row(2, valid, 'other'),
    row(3, { ...update, k: 'd' }, 'other'),
    row(4, { ...valid, ch: key(7, 8) }),
    row(5, { ...valid, a: key(9, 8) }),
    row(6, { ...valid, v: 100 }),
    row(7, { ...valid, prev: key(55) }),
    row(8, { ...valid, author: 'one' }),
    row(9, { ...valid, values: { status: 'Not a status' } }),
    row(10, { ...base, v: 1, values: { ...card, hidden: 'ignored' } }),
    row(11, { ...valid, values: { title: '' } }),
    row(12, { ...valid, rec: key(50) }),
    row(13, { ...valid, k: 'g' }),
  ]
  expect(project(board, [...ignored, create])).toEqual(project(board, [create]))
  expect(
    installations({ parts: { app: { format: 1, apps: [{ ...board, template: 'office' }] } } })
  ).toBeNull()
  expect(
    installations({ parts: { app: { format: 1, apps: [{ ...board, see: 'author == me' }] } } })
  ).toBeNull()
  expect(installations({ parts: { app: { format: 1, apps: [board, board] } } })).toBeNull()
})

test('public votes count once per proposal and signer regardless of arrival order', () => {
  const poll: Installation = { ...board, template: 'poll' }
  const yes = { ...base, v: 1, values: { proposal: 'Summer', vote: 'Yes' } }
  const no = { ...base, v: 1, values: { proposal: 'Summer', vote: 'No' } }
  const votes = [row(3, yes), row(2, no), row(4, yes, 'two')]
  const result = project(poll, votes)
  expect(result).toEqual(project(poll, [...votes].reverse()))
  expect(result).toHaveLength(2)
  expect(result.find(r => r.author === 'one')?.id).toBe([key(2), key(3)].sort()[0])
})

test('an ordinary member never installs, impersonates, or posts after losing the room or its send permission', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Anna', clock)
  const b = await makeMember(hub, 'Ben', clock)
  const room = await a.servers.create('Club')
  const ch = general(a, room)
  await joinWithCode(clock, a, room, b)
  const owner = a.servers.workspace
  const member = b.servers.workspace
  const install = { op: 'install', template: 'poll', ch } as const
  const role = await a.servers.roles.createRole(room, {
    name: 'Managers',
    color: null,
    bits: P.ManageServer,
  })
  await a.servers.roles.assignRole(room, b.node.ik, role)
  await pump(clock, async () => (await member.list(room, active)).manage, 'manager role arrives')
  await member.write(room, install, active)
  await pump(
    clock,
    async () => (await owner.list(room, active)).apps.length === 1,
    'poll installed by manager'
  )
  const app = (await owner.list(room, active)).apps[0].id
  await a.servers.roles.revokeRole(room, b.node.ik, role)
  await pump(clock, async () => !(await member.list(room, active)).manage, 'manager revoked')
  await expect(member.write(room, { op: 'remove', app }, active)).rejects.toThrow('Manage server')
  const add = { op: 'create', app, values: { proposal: 'Friday', vote: 'Yes' } } as const
  await expect(member.write(room, add, () => false)).rejects.toThrow()
  await expect(
    member.write(room, { ...add, values: { ...add.values, author: a.node.ik } }, active)
  ).rejects.toThrow()
  await member.write(room, add, active)
  await expect(member.write(room, add, active)).rejects.toThrow('already voted')
  await pump(
    clock,
    async () => (await owner.list(room, active)).apps[0]?.rows.length === 1,
    'signed vote visible'
  )
  await a.servers.setOverwrite(room, ch, `u:${b.node.ik}`, 0, P.SendMessages)
  await pump(clock, async () => !(await member.list(room, active)).apps[0]?.writable, 'send denied')
  await expect(member.write(room, add, active)).rejects.toThrow('cannot write')
  await a.servers.roles.kick(room, b.node.ik)
  await pump(clock, () => b.servers.myMembership(room) !== 'join', 'member removed')
  await expect(member.list(room, active)).rejects.toThrow()
  await expect(member.write(room, add, active)).rejects.toThrow()
  expect((await owner.list(room, active)).apps[0].rows).toEqual([])
}, 60000)

test('a local copy cannot vouch for altered data or move a signed record to a fresh installation', async () => {
  const clock = new ManualClock()
  const a = await makeMember(new Hub(), 'Ada', clock)
  const room = await a.servers.create('Sketches')
  const ch = general(a, room)
  const ws = a.servers.workspace
  const install = { op: 'install', template: 'board', ch } as const
  await ws.write(room, install, active)
  const app = (await ws.list(room, active)).apps[0].id
  const id = await ws.write(room, { op: 'create', app, values: card }, active)
  const saved = await a.store.db.get('events', id)
  if (!saved) throw new Error('Missing signed operation')
  expect(saved).toMatchObject({ layer: 'c', type: 'app', sender: a.node.ik, chan: ch })
  const altered = {
    ...saved.wire,
    c: { ...saved.wire.c, values: { ...card, title: 'not signed' } },
  }
  await a.store.db.put('events', { ...saved, wire: altered })
  expect((await ws.list(room, active)).apps[0].rows).toEqual([])
  await a.store.db.put('events', saved)
  expect((await ws.list(room, active)).apps[0].rows).toHaveLength(1)
  await ws.write(room, { op: 'remove', app }, active)
  await ws.write(room, install, active)
  const next = (await ws.list(room, active)).apps[0]
  expect(next.id).not.toBe(app)
  expect(next.rows).toEqual([])
  await expect(ws.write(room, { op: 'create', app, values: card }, active)).rejects.toThrow(
    'changed'
  )
}, 60000)

test('viewing consent and public channel requirements apply to every read and write', async () => {
  const a = await makeMember(new Hub(), 'Ada', new ManualClock())
  const room = await a.servers.create('Sketches')
  const ch = general(a, room)
  const privateChannel = await a.servers.addChannel(room, 'Hidden', { restrictView: true })
  const ws = a.servers.workspace
  const install = { op: 'install', template: 'board', ch } as const
  const hidden = (id?: string) => id !== ch
  await expect(ws.write(room, { ...install, ch: privateChannel }, active)).rejects.toThrow()
  await expect(ws.write(room, install, hidden)).rejects.toThrow()
  await ws.write(room, install, active)
  const app = (await ws.list(room, active)).apps[0].id
  expect((await ws.list(room, hidden)).apps).toEqual([])
  await expect(ws.write(room, { op: 'create', app, values: card }, hidden)).rejects.toThrow()
  await a.servers.emitter.setHistory(room, 'joined')
  expect((await ws.list(room, active)).apps).toEqual([])
  await a.servers.emitter.setHistory(room, 'shared')
  expect((await ws.list(room, active)).apps[0].id).toBe(app)
  await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 300 })
  expect((await ws.list(room, active)).apps).toEqual([])
}, 60000)

test('the signed room resolver rejects a member without permission at the event position', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const room = await a.servers.create('Club')
  await joinWithCode(clock, a, room, b)
  const ch = general(a, room)
  const install = { op: 'install', template: 'board', ch } as const
  await a.servers.workspace.write(room, install, active)
  await pump(
    clock,
    () => installations(b.servers.sumOf(room).settings)?.length === 1,
    'install reaches member'
  )
  const app = (await b.servers.workspace.list(room, active)).apps[0]
  const settings = await signed(b, room, 'settings', {
    name: 'Club',
    parts: { app: { format: 1, apps: [] } },
  })
  expect(await deliver(a, room, settings.wire, clock.now())).toBe('rejected')
  await a.servers.setOverwrite(room, ch, `u:${b.node.ik}`, 0, P.SendMessages)
  await pump(
    clock,
    async () => !(await b.servers.workspace.list(room, active)).apps[0].writable,
    'send blocked'
  )
  const op = await signed(b, room, 'app', { ch, a: app.id, k: 'w', v: 1, values: card })
  expect(await deliver(a, room, op.wire, clock.now())).toBe('rejected')
  expect((await a.servers.workspace.list(room, active)).apps[0].rows).toEqual([])
}, 60000)

test('a member can write offline and the returning owner receives the signed record', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const room = await a.servers.create('Shared ideas')
  await joinWithCode(clock, a, room, b)
  await a.servers.workspace.write(
    room,
    { op: 'install', template: 'board', ch: general(a, room) },
    active
  )
  await pump(
    clock,
    () => installations(b.servers.sumOf(room).settings)?.length === 1,
    'board reaches Bob'
  )
  const app = (await b.servers.workspace.list(room, active)).apps[0].id
  stopMember(a)
  const id = await b.servers.workspace.write(room, { op: 'create', app, values: card }, active)
  const local = (await b.servers.workspace.list(room, active)).apps[0].rows
  expect(local[0]).toMatchObject({ id, author: b.node.ik, values: card })
  const back = await restart(hub, a, clock)
  await pump(
    clock,
    async () => (await back.servers.workspace.list(room, active)).apps[0]?.rows.length === 1,
    'offline card reaches the owner'
  )
  expect((await back.servers.workspace.list(room, active)).apps[0].rows).toEqual(local)
}, 60000)
