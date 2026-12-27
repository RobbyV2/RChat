import { expect, test } from 'bun:test'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { Coedit } from '../../components/apps/coedit'
import { StructuredChanges, StructuredDocument } from '../../components/apps/structured'
import { ApiError } from '../api'
import { ops } from '../api/gen'
import { coeditSession, type CoeditSource } from '../apps/coedit'
import { coeditSource } from '../apps/coedit_api'
import type { AppRecord, InstalledApp } from '../apps/installed'
import { setCell, type Tab } from '../apps/office'
import { calculate } from '../apps/office_sheet'
import {
  canRequestMerge,
  documentValue,
  mergeDocument,
  type Sheet,
  type Structured,
} from '../apps/structured'
import { appTemplates } from '../apps/templates'
import { AccountProvider } from '../client/react'
import { ManualTime } from '../clock'
import { dmWith, drain, me, summary, user } from './fixtures'
import { testAccount } from './test_account'

const costs: Tab = {
  name: 'Costs',
  cells: [
    { at: 'A1', input: '1' },
    { at: 'B1', input: '2' },
    { at: 'C1', input: '=SUM(A1:B1)' },
  ],
}
const sheet = { tabs: [costs] }
const deck = { slides: [{ title: 'First', body: 'Intro' }] }
const scene = { shapes: [{ kind: 'note' as const, x: 10, y: 15, text: 'Idea' }] }
const update = (at: string, input: string, book: Sheet = sheet) => ({
  tabs: [setCell(book.tabs[0], at, input)],
})
const snapshot = (value: unknown, version = 1, base: string | null = 'opaque #' + version) => ({
  version,
  value,
  base,
  vector: 'V' + version,
  reset: false,
  state: 'stamp',
  update: 'update',
})
type Reply = ReturnType<typeof snapshot>
type Body = Parameters<CoeditSource['write']>[1]
type Results = { version: number; values: string[][] }

function fixture(kind = 'sheet', value: Structured = sheet, maxKiB?: number) {
  const time = new ManualTime()
  const session = new AbortController()
  const writes: Body[] = []
  const calls: AbortSignal[] = []
  const api: CoeditSource = {
    read: async () => f.remote,
    write: async (_, body) => (f.remote = snapshot(body.value, body.version + 1)),
    values: async () => ({ version: f.remote.version, values: [['1', '2', '3']] }),
  }
  const editor = coeditSession({
    kind,
    maxKiB,
    time,
    session: session.signal,
    onSaved: () => {
      f.saved++
    },
    source: {
      read: (signal, since) => api.read(signal, since),
      write(signal, body) {
        writes.push(body)
        return api.write(signal, body)
      },
      values(signal) {
        calls.push(signal)
        return api.values!(signal)
      },
    },
  })
  const f = {
    editor,
    time,
    session,
    api,
    writes,
    calls,
    remote: snapshot(value),
    saved: 0,
    view: editor.store.getState,
    async open() {
      const stop = editor.connect()
      await drain()
      return stop
    },
  }
  return f
}

test('structured projections are exact, reject duplicate cells and invalid controls, and render with no recursive live actions', () => {
  const malformed = { tabs: [{ name: 'Costs', cells: [costs.cells[0], costs.cells[0]] }] }
  expect(documentValue('sheet', malformed)).toBeNull()
  expect(documentValue('sheet', { ...sheet, html: 'bad' })).toBeNull()
  expect(documentValue('scene', { shapes: [{ ...scene.shapes[0], x: Infinity }] })).toBeNull()
  expect(documentValue('scene', deck)).toBeNull()
  expect(documentValue('slides', sheet)).toBeNull()
  const cases: [Structured, string][] = [
    [sheet, 'Add sheet'],
    [deck, 'Add slide'],
    [scene, 'Add note'],
  ]
  for (const [value, label] of cases) {
    const reader = html(<StructuredDocument value={value} />)
    const editor = html(
      <StructuredDocument
        value={value}
        onChange={() => {
          throw new Error('unexpected edit')
        }}
      />
    )
    expect(reader).not.toContain(label)
    expect(editor).toContain(label)
    expect(reader + editor).not.toMatch(/Edit live|Version history|Import XLSX|Save now/)
  }
  expect(html(<StructuredDocument value={{ tabs: [] }} />)).toContain('Sheet1')
  expect(html(<StructuredDocument value={{ slides: [] }} />)).toContain('Untitled slide')
})

test('the comparison points to an off-screen change but never interprets cell inputs as markup', () => {
  const mine = update('XFD1048576', '<img src="invalid">')
  const view = html(<StructuredChanges mine={mine} saved={sheet} />)
  expect(view).toContain('Costs!XFD1048576')
  expect(view).not.toContain('<img')
  expect(html(<StructuredChanges mine={deck} saved={{ slides: [] }} />)).toContain('Slide 1')
  expect(html(<StructuredChanges mine={scene} saved={{ shapes: [] }} />)).toContain('Shape 1')
})

test('when a rejection cannot be refreshed, never offer the stale base as the saved version', async () => {
  const f = fixture()
  const stop = await f.open()
  f.api.write = async () => {
    f.api.read = async () => {
      throw new TypeError('offline')
    }
    throw new ApiError('stale', 409)
  }
  const mine = update('A1', 'mine')
  f.editor.edit(mine)
  await f.editor.save()
  expect(f.view()).toMatchObject({ conflict: true, dirty: true, latest: null, draft: mine })
  f.editor.resolve(1, f.view().draft!, 'theirs')
  expect(f.view().dirty).toBe(true)
  f.api.read = async () => snapshot(update('A1', 'latest'), 2)
  await f.editor.refresh()
  expect(f.view().latest).toEqual(update('A1', 'latest'))
  expect(f.writes).toHaveLength(1)
  stop()
})

test('a stale save response never acknowledges the draft or starts an automatic retry', async () => {
  const f = fixture()
  const stop = await f.open()
  const late = Promise.withResolvers<Reply>()
  f.api.write = () => late.promise
  const mine = update('A1', 'new')
  f.editor.edit(mine)
  const save = f.editor.save()
  await drain()
  f.remote = snapshot(update('A1', 'theirs'), 4)
  f.editor.observe(4)
  late.resolve(snapshot(mine, 2))
  await save
  expect(f.view()).toMatchObject({ dirty: true, conflict: true, latest: null, draft: mine })
  f.time.advance(6000)
  await drain()
  expect(f.view()).toMatchObject({ dirty: true, conflict: true, version: 4, draft: mine })
  expect(f.writes).toHaveLength(1)
  stop()
})

test('an invalid local shape cannot replace a draft, and an oversized slide stays editable without upload', async () => {
  const f = fixture('slides', deck, 1)
  const stop = await f.open()
  const large = { slides: [{ title: 'Notes', body: '🌳'.repeat(270) }] }
  f.editor.edit(large)
  f.editor.edit(scene)
  expect(f.view().draft).toEqual(large)
  await f.editor.save()
  expect(f.writes).toHaveLength(0)
  expect(f.view().error).toContain('1 KiB')
  f.editor.edit({ slides: [{ title: 'Notes', body: 'short' }] })
  await f.editor.save()
  expect(f.writes).toHaveLength(1)
  expect(f.view().dirty).toBe(false)
  stop()
})

test('a second editor submits the original token and unmerged draft for a disjoint cell, then both see the merged answer', async () => {
  const a = fixture()
  const b = fixture()
  const mine = update('A1', '12')
  const theirs = update('B1', '30')
  const merged = update('B1', '30', mine)
  const stopA = await a.open()
  const stopB = await b.open()
  a.editor.edit(mine)
  b.editor.edit(theirs)
  await a.editor.save()
  b.remote = a.remote
  b.api.write = async () => (a.remote = b.remote = snapshot(merged, 3, 'fresh base'))
  await b.editor.save()
  expect(b.writes).toEqual([{ version: 1, value: theirs, base: 'opaque #1' }])
  expect(b.view()).toMatchObject({ draft: merged, latest: merged, dirty: false, version: 3 })
  await a.editor.refresh()
  expect(a.view().draft).toEqual(merged)
  expect(calculate(merged.tabs[0]).display('C1')).toBe('42')
  const next = update('A1', '11', merged)
  b.api.write = async () => snapshot(next, 4)
  b.editor.edit(next)
  await b.editor.save()
  expect(b.writes[1]).toEqual({ version: 3, value: next, base: 'fresh base' })
  stopA()
  stopB()
})

test('a sheet edited offline resumes with its original merge base after a disjoint remote change', async () => {
  const f = fixture()
  const stop = await f.open()
  const mine = update('A1', '12')
  const merged = update('B1', '30', mine)
  f.api.read = async () => {
    throw new TypeError('offline')
  }
  f.editor.edit(mine)
  f.time.advance(700)
  await drain()
  expect(f.view()).toMatchObject({ draft: mine, dirty: true })
  f.api.read = async () => snapshot(update('B1', '30'), 2)
  f.api.write = async () => snapshot(merged, 3)
  await f.editor.refresh()
  expect(f.writes).toHaveLength(0)
  f.time.advance(700)
  await drain()
  expect(f.writes).toEqual([{ version: 1, base: 'opaque #1', value: mine }])
  expect(f.view()).toMatchObject({ draft: merged, version: 3, dirty: false })
  stop()
})

test('concurrent remove, same-cell writes, tab changes and absent tokens require review, never unguarded submission', async () => {
  for (const [base, remote] of [
    ['opaque', update('A1', '')],
    ['opaque', update('A1', 'theirs')],
    ['opaque', { tabs: [{ ...costs, name: 'renamed' }] }],
    [null, update('B1', 'disjoint')],
  ] as const) {
    const f = fixture()
    f.remote = snapshot(sheet, 1, base)
    const stop = await f.open()
    const mine = update('A1', 'mine')
    f.editor.edit(mine)
    f.remote = snapshot(remote, 2)
    await f.editor.save()
    expect(f.view()).toMatchObject({ draft: mine, latest: remote, dirty: true, conflict: true })
    f.time.advance(3000)
    await drain()
    expect(f.writes).toHaveLength(0)
    const draft = f.view().draft!
    f.remote = snapshot(update('A1', 'third'), 3)
    await f.editor.resolve(2, draft, 'mine')
    expect(f.writes).toHaveLength(0)
    await f.editor.resolve(3, f.view().draft!, 'mine')
    expect(f.writes).toEqual([{ version: 3, value: mine }])
    stop()
  }
})

test('a server conflict during sheet save refetches, leaves local cells intact, and never automatically retries', async () => {
  const f = fixture()
  const stop = await f.open()
  const mine = update('A1', '12')
  const remote = update('B1', '15')
  f.editor.edit(mine)
  f.api.write = async () => {
    f.remote = snapshot(remote, 2)
    throw new ApiError('stale', 409)
  }
  await f.editor.save()
  expect(f.view()).toMatchObject({
    version: 2,
    conflict: true,
    dirty: true,
    draft: mine,
    latest: remote,
  })
  f.time.advance(12000)
  await drain()
  await f.editor.save()
  expect(f.writes).toHaveLength(1)
  f.editor.resolve(2, f.view().draft!, 'theirs')
  expect(f.view()).toMatchObject({ draft: remote, dirty: false, conflict: false })
  stop()
})

test('typing during a sheet save reapplies just later edits and preserves remote deletions and cell order', async () => {
  const f = fixture()
  const stop = await f.open()
  const first = update('A1', '7')
  const next = update('A1', '8', first)
  const complete = Promise.withResolvers<Reply>()
  f.api.write = () => complete.promise
  f.editor.edit(first)
  const pending = f.editor.save()
  await drain()
  f.editor.edit(next)
  const remote = update('B1', '', first)
  f.remote = snapshot(remote, 2)
  complete.resolve(f.remote)
  await pending
  const expected = update('A1', '8', remote)
  expect(f.view()).toMatchObject({ draft: expected, latest: remote, dirty: true, conflict: false })
  expect(mergeDocument(first, next, update('A1', '9', first))).toBeNull()
  f.api.write = async () => snapshot(expected, 3)
  f.time.advance(700)
  await drain()
  expect(f.writes[1]).toEqual({ version: 2, base: 'opaque #2', value: expected })
  stop()
})

test('decks and whiteboards send independent properties with the original base and require review for collisions', async () => {
  const cases: [string, Structured, Structured, Structured, Structured, Structured][] = [
    [
      'slides',
      deck,
      { slides: [{ title: 'New', body: 'Intro' }] },
      { slides: [{ title: 'First', body: 'Body' }] },
      { slides: [{ title: 'New', body: 'Body' }] },
      { slides: [{ title: 'Other', body: 'Intro' }] },
    ],
    [
      'scene',
      scene,
      { shapes: [{ ...scene.shapes[0], x: 40 }] },
      { shapes: [{ ...scene.shapes[0], text: 'Note' }] },
      { shapes: [{ ...scene.shapes[0], x: 40, text: 'Note' }] },
      { shapes: [{ ...scene.shapes[0], x: 44 }] },
    ],
  ]
  for (const [kind, base, mine, theirs, merged, other] of cases) {
    const f = fixture(kind, base)
    const stop = await f.open()
    f.editor.edit(mine)
    f.remote = snapshot(theirs, 2)
    f.api.write = async () => snapshot(merged, 3)
    await f.editor.save()
    expect(f.writes).toEqual([{ version: 1, base: 'opaque #1', value: mine }])
    expect(f.view()).toMatchObject({ draft: merged, dirty: false, version: 3 })
    expect(canRequestMerge(base, mine, other)).toBe(false)
    expect(mergeDocument(base, mine, theirs)).toBeNull()
    stop()
  }
  expect(canRequestMerge(deck, deck, { slides: [] })).toBe(false)
  expect(canRequestMerge(scene, scene, { shapes: [{ ...scene.shapes[0], kind: 'box' }] })).toBe(
    false
  )
})

test('old calculation responses never attach to another revision or a dirty sheet; formulas recalculate after save', async () => {
  const f = fixture()
  const late = Promise.withResolvers<Results>()
  f.api.values = () => late.promise
  const stop = await f.open()
  f.time.advance(1500)
  expect(f.calls).toHaveLength(1)
  const next = update('A1', '3')
  f.editor.edit(next)
  expect(f.calls[0].aborted).toBe(true)
  late.resolve({ version: 1, values: [['privileged', 'old', 'value']] })
  await drain()
  expect(f.view().calculation).toBeNull()
  expect(calculate(next.tabs[0]).display('C1')).toBe('5')
  await f.editor.save()
  f.api.values = async () => ({ version: 2, values: [['2', '5', '3']] })
  f.time.advance(1500)
  await drain()
  const result = f.view().calculation
  expect(result).toEqual({ status: 'ready', values: [['2', '5', '3']] })
  if (result?.status !== 'ready') throw new Error('expected server values')
  expect(calculate(next.tabs[0], result.values[0]).display('C1')).toBe('5')
  expect(html(<StructuredDocument value={next} calculation={result} />)).toContain(
    'Computed on the server'
  )
  f.remote = snapshot(update('B1', '8', next), 3)
  await f.editor.observe(3)
  expect(f.view().calculation?.status).toBe('pending')
  f.time.advance(1500)
  await drain()
  expect(f.view().calculation?.status).toBe('failed')
  f.api.values = async () => ({ version: 3, values: [['mismatched order length']] })
  f.editor.calculate()
  await drain()
  expect(f.view().calculation?.status).toBe('failed')
  stop()
})

test('a denied read, denied calculation, invalid remote projection, or session end clears the entire structured editor', async () => {
  for (const reason of ['read', 'calculation', 'invalid', 'session']) {
    const f = fixture()
    const stop = await f.open()
    if (reason === 'calculation') {
      f.api.values = async () => {
        throw new ApiError('denied', 403)
      }
      f.editor.calculate()
    } else {
      f.editor.edit(update('B1', 'mine'))
      if (reason === 'session') f.session.abort()
      else {
        f.api.read = async () => {
          if (reason === 'read') throw new ApiError('hidden', 404)
          return snapshot(scene, 2)
        }
        await f.editor.refresh()
      }
    }
    await drain()
    expect(f.view()).toMatchObject({ draft: null, latest: null, dirty: false, calculation: null })
    expect(f.time.pending).toBe(0)
    expect(f.writes).toHaveLength(0)
    stop()
  }
})

function accountFixture() {
  const owner = testAccount('alice')
  const dms = [dmWith(7, user('bob'))]
  const login = {
    me: me('alice', { servers: [summary('team')], dms }),
    dms,
    guest: false,
    settings: { ...owner.store.getState().settings, workspace_apps: true, e2ee: false },
  }
  owner.store.setState(login)
  Object.assign(owner.store.getInitialState(), login)
  const app: InstalledApp = {
    id: 14,
    server: 'team',
    state: 'on',
    revision: 2,
    can_manage: false,
    definition: appTemplates.find(a => a.id === 'office')!,
  }
  const record: AppRecord = {
    id: 'book',
    version: 1,
    created_at: 1,
    updated_at: 1,
    collection: 'sheets',
    author: 'alice',
    values: { content: sheet },
  }
  const path = { app: 14, rec: 'book', field: 'content' }
  return { owner, app, record, path }
}

test('the live launch action follows the visible projection and current workspace gate for every structured kind', () => {
  const { owner, app, record } = accountFixture()
  const markup = (kind: string, value: unknown, installed = app) =>
    html(
      <AccountProvider session={owner}>
        <Coedit
          appId={14}
          app={installed}
          record={{ ...record, values: { content: value } }}
          field={{ name: 'content', type: 'doc', doc: { kind } }}
          onSaved={() => {
            throw new Error('unexpected save')
          }}
        />
      </AccountProvider>
    )
  for (const [kind, value] of [
    ['sheet', sheet],
    ['slides', deck],
    ['scene', scene],
  ] as const)
    expect(markup(kind, value)).toContain('Edit live')
  expect(markup('slides', sheet)).toBe('')
  expect(markup('sheet', null)).toBe('')
  expect(markup('scene', scene, { ...app, state: 'paused' })).toBe('')
  expect(markup('sheet', sheet, { ...app, server: 'other' })).toBe('')
})

test('gate loss aborts a pending write immediately and a late result cannot repopulate the editor', async () => {
  for (const loss of ['membership', 'apps', 'dm', 'guest']) {
    const { owner, app, path } = accountFixture()
    const target = loss === 'dm' ? { ...app, server: '', dm: 7 } : app
    const time = new ManualTime()
    const pending = Promise.withResolvers<Reply>()
    const signals: AbortSignal[] = []
    const source = coeditSource(owner, path, target)
    owner.api.call = (async (op: unknown, args: { signal: AbortSignal }) => {
      signals.push(args.signal)
      if (op === ops.doc_state) return snapshot(sheet)
      if (op === ops.doc_edit) return pending.promise
      throw new Error('unexpected call')
    }) as typeof owner.api.call
    let saves = 0
    const editor = coeditSession({
      kind: 'sheet',
      source,
      time,
      session: owner.lifetime.sessionMark(),
      onSaved: () => saves++,
    })
    const stop = editor.connect()
    await drain()
    editor.edit(update('B1', 'mine'))
    const save = editor.save()
    await drain()
    expect(editor.store.getState().busy).toBe('saving')
    if (loss === 'membership') owner.store.setState({ me: me('alice', { servers: [] }) })
    if (loss === 'apps')
      owner.store.setState(s => ({ settings: { ...s.settings, workspace_apps: false } }))
    if (loss === 'dm')
      owner.store.setState(s => ({ dms: s.dms.map(d => ({ ...d, closed: true })) }))
    if (loss === 'guest') owner.store.setState({ guest: true })
    expect(signals.at(-1)?.aborted).toBe(true)
    pending.resolve(snapshot(sheet, 4))
    await save
    expect(editor.store.getState()).toMatchObject({
      revoked: true,
      draft: null,
      latest: null,
      calculation: null,
    })
    expect(saves).toBe(0)
    expect(time.pending).toBe(0)
    stop()
  }
})

test('the generated operations send structured JSON and bind calculations to the same workbook and field', async () => {
  const { owner, app, path } = accountFixture()
  const calls: { op: unknown; args: unknown }[] = []
  owner.api.call = (async (op: unknown, args: unknown) => {
    calls.push({ op, args })
    return op === ops.sheet_values ? { version: 2, values: [[]] } : snapshot(sheet, 2)
  }) as typeof owner.api.call
  const source = coeditSource(owner, path, app)
  const stop = new AbortController()
  const body = { version: 1, base: 'a token from the server', value: sheet }
  await source.write(stop.signal, body)
  await source.values!(stop.signal)
  expect(calls[0].op).toBe(ops.doc_edit)
  expect(calls[0].args).toMatchObject({ path, body })
  expect(calls[1].op).toBe(ops.sheet_values)
  expect(calls[1].args).toMatchObject({
    path: { app: 14, book: 'book' },
    query: { field: 'content' },
  })
})
