import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { canonicalData } from '../packages/value'
import { permissionDesk } from '../plugins/grants'
import { createViewing, type ViewingTarget } from '../viewing'
import { openPluginSurface, type AppQuestion, type MemberApp } from '../apps/surface_session'
import { samplePlugin } from './helpers/plugin_package'
import { answerPrompt } from './helpers/viewing'

async function fixture(kind: 'p2p' | 'hosted' = 'hosted', optional: string[] = []) {
  const profile = new AbortController()
  const closed = new AbortController()
  const scope = { kind, ended: profile.signal }
  const clock = new ManualTime()
  const viewing = createViewing({ origin: '', scoped: key => key })
  const target: ViewingTarget = { kind: 'app', key: 'test-app', name: 'Office', sensitive: false }
  const plugin = await samplePlugin({
    permissions: { required: ['signals'], optional },
  })
  const grants = (await permissionDesk({
    clock,
    scope,
    platform: { kind: 'web' },
    present: q => q.accept([]),
  })(plugin, []))!
  const commits: string[] = []
  const questions: AppQuestion[] = []
  const present = (question: AppQuestion) => {
    questions.push(question)
  }
  const visible = canonicalData({ note: 'paper' })
  const app: MemberApp = {
    target,
    scope,
    viewing,
    closed: closed.signal,
    requires: { id: plugin.id, version: '^1.0.0' },
    read: async () => visible,
    prepare: async change => ({
      effects: [],
      posts: change.op === 'run' ? [{ channel: 'garden', text: 'A new note' }] : [],
      async commit() {
        commits.push(change.op)
        return { ok: true, undo: async () => !!commits.pop() }
      },
    }),
  }
  const visit = async () => {
    const result = viewing.requestViewing(target)
    answerPrompt(viewing, true)
    await result
  }
  const launch = async () => {
    await visit()
    const opening = openPluginSurface(app, grants, plugin, present)
    const first = questions.shift()!
    expect(first.egress).toBe(true)
    first.accept([])
    return (await opening)!
  }
  return {
    app,
    visit,
    plugin,
    questions,
    profile,
    viewing,
    grants,
    commits,
    present,
    visible,
    launch,
  }
}

test('consent to view, the plugin association, the identity and the member decision are independent', async () => {
  const { app, visit, plugin, questions, profile, grants, present } = await fixture()
  expect(await openPluginSurface(app, grants, plugin, present)).toBeNull()
  await visit()
  const other = { ...app, scope: { ...app.scope } }
  expect(await openPluginSurface(other, grants, plugin, present)).toBeNull()
  const newer = { ...app, requires: { id: plugin.id, version: '^2.0.0' } }
  expect(await openPluginSurface(newer, grants, plugin, present)).toBeNull()
  expect(questions).toHaveLength(0)
  const request = openPluginSurface(app, grants, plugin, present)
  questions[0].cancel()
  expect(await request).toBeNull()
  profile.abort()
})

for (const kind of ['hosted', 'p2p'] as const) {
  test(kind + ' surfaces read masked data and need a separate click to write', async () => {
    const { launch, commits, visible, profile } = await fixture(kind)
    const { call, controls } = await launch()
    const read = await call(canonicalData({ op: 'get', record: 'notes' }))
    if (!read.ok) throw new Error('Read denied')
    expect(read.data).toEqual(visible)
    read.data.fill(0)
    expect(visible[0]).toBe(123)
    const change = canonicalData({
      op: 'update',
      record: 'notes',
      version: 1,
      values: { tag: 'lamp' },
    })
    const refusal = await call(change)
    if (refusal.ok) throw new Error('A read grant cannot write')
    expect(refusal.refusal.reason?.control).toBe('app_session')
    for (const op of [
      { op: 'allow' },
      { op: 'confirm' },
      { op: 'get', record: 'notes', member: 'someone' },
      { op: 'page', query: 'all', params: {}, limit: 201 },
    ])
      expect((await call(canonicalData(op))).ok).toBe(false)
    expect(commits).toHaveLength(0)
    controls.allow()
    expect((await call(change)).ok).toBe(true)
    expect(controls.snapshot().changes).toBe(1)
    expect(await controls.undo()).toBe(true)
    expect(await controls.undo()).toBe(false)
    expect(commits).toHaveLength(0)
    profile.abort()
    expect(controls.snapshot().status).toBe('closed')
    expect((await call(change)).ok).toBe(false)
  })
}

test('each destructive operation and action gets its own preview and a single decision', async () => {
  const { launch, questions, profile, commits } = await fixture()
  const { call, controls } = await launch()
  controls.allow()
  const remove = canonicalData({ op: 'delete', record: 'notes', version: 1 })
  const first = call(remove)
  await Promise.resolve()
  const q = questions.shift()!
  expect(q.change?.op).toBe('delete')
  expect((await call(remove)).ok).toBe(false)
  expect(q.accept([])).toBe(true)
  expect(q.accept([])).toBe(false)
  expect((await first).ok).toBe(true)
  expect(commits).toEqual(['delete'])
  const second = call(canonicalData({ op: 'run', action: 'post', args: {} }))
  await Promise.resolve()
  expect(questions[0].posts).toEqual([{ channel: 'garden', text: 'A new note' }])
  controls.stop()
  expect(questions[0].accept([])).toBe(false)
  expect((await second).ok).toBe(false)
  expect(commits).toEqual(['delete'])
  profile.abort()
})

test('losing app consent discards a late read and revokes the controls', async () => {
  const { app, viewing, launch, profile } = await fixture()
  let finish!: (data: Uint8Array) => void
  app.read = () =>
    new Promise(resolve => {
      finish = resolve
    })
  const { call, controls } = await launch()
  const request = call(canonicalData({ op: 'get', record: 'notes' }))
  viewing.forgetViewing(app.target)
  finish(canonicalData({ note: 'hidden' }))
  expect((await request).ok).toBe(false)
  expect(controls.snapshot().status).toBe('closed')
  profile.abort()
})

test('changing the plugin grant closes the current app and dismisses pending changes', async () => {
  const permission = 'net:api.example.com'
  const { launch, questions, commits, profile, grants, plugin } = await fixture('p2p', [permission])
  const { call, controls } = await launch()
  controls.allow()
  const pending = call(canonicalData({ op: 'delete', record: 'notes', version: 1 }))
  await Promise.resolve()
  const q = questions.shift()!
  expect(q.change?.op).toBe('delete')
  const request = grants.gesture(plugin, 'connect')!
  expect(await grants.request(plugin, 'connect', request.token, [permission])).toBe(true)
  expect(grants.has(plugin, permission)).toBe(true)
  expect(q.signal.aborted).toBe(true)
  expect(q.accept([])).toBe(false)
  expect((await pending).ok).toBe(false)
  expect(commits).toHaveLength(0)
  expect(controls.snapshot().status).toBe('closed')
  expect((await call(canonicalData({ op: 'get', record: 'notes' }))).ok).toBe(false)
  profile.abort()
})
