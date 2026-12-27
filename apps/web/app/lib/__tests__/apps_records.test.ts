import { expect, test } from 'bun:test'
import { ApiError } from '../api'
import type {
  AppClient,
  AppPage,
  AppQuery,
  AppRecord,
  AppWrite,
  Collection,
  Field,
} from '../apps/installed'
import { chartValues, exportPage, filterPage, recordTitle, visibleFields } from '../apps/records'
import { draftInput, recordPatch } from '../apps/records_form'
import { recordPager } from '../apps/records_page'
import { Refused, conflict, invalid } from '../refusal'

const row = (id: string, values: AppRecord['values'] = {}): AppRecord => ({
  collection: 'cards',
  id,
  version: 2,
  author: '',
  created_at: 1000,
  updated_at: 2000,
  values,
})
const page = (records: AppRecord[], cursor: string | null = null): AppPage => ({
  records,
  more: !!cursor,
  cursor,
})
const noWrite: AppClient['write'] = async () => {
  throw new Error('Unexpected write')
}

test('fresh searches, session changes and unmount ignore late pages even when the transport ignores abort', async () => {
  const first = Promise.withResolvers<AppPage>()
  const old = Promise.withResolvers<AppPage>()
  const session = new AbortController()
  const signals: (AbortSignal | undefined)[] = []
  const client = {
    query: async (_app: number, query: AppQuery, signal?: AbortSignal) => {
      signals.push(signal)
      if (!query.q) return first.promise
      return query.q === 'new' ? page([row('new')]) : old.promise
    },
    write: noWrite,
  }
  const pager = recordPager(client, 7, 'cards', session.signal)
  const disconnect = pager.connect()
  await pager.search(' new ')
  first.resolve(page([row('stale')]))
  await first.promise
  expect(signals[0]?.aborted).toBe(true)
  expect(pager.store.getState().records).toEqual([row('new')])
  const late = pager.search('old')
  session.abort()
  old.resolve(page([row('private')]))
  await late
  expect(signals[2]?.aborted).toBe(true)
  expect(pager.store.getState().records).toEqual([])
  expect(pager.store.getState().q).toBe('')
  disconnect()
  const other = recordPager(client, 7, 'cards', new AbortController().signal)
  const close = other.connect()
  const pending = other.search('new')
  close()
  await pending
  expect(other.store.getState().records).toEqual([])
})

test('paging follows sparse continuations and retries an expired cursor once without changing search', async () => {
  const queries: AppQuery[] = []
  const pager = recordPager(
    {
      query: async (_app, query) => {
        queries.push(query)
        if (query.cursor === 'expired') throw new Refused(invalid('cursor', 'has expired'))
        return query.cursor ? page([row('two')], 'expired') : page([], 'sparse')
      },
      write: noWrite,
    },
    1,
    'cards',
    new AbortController().signal
  )
  await pager.search('cards')
  expect(pager.store.getState().next).toBe('sparse')
  await pager.next()
  expect(pager.store.getState().records[0].id).toBe('two')
  await pager.back()
  await pager.next()
  await pager.next()
  expect(queries.map(q => q.cursor)).toEqual([
    undefined,
    'sparse',
    undefined,
    'sparse',
    'expired',
    undefined,
  ])
  expect(queries.every(q => q.q === 'cards' && q.collection === 'cards')).toBe(true)
  expect(pager.store.getState()).toMatchObject({ error: null, previous: [], next: 'sparse' })
})

test('writes cancel an older read, replace masked fields, and never race a second save', async () => {
  const writes: AppWrite[] = []
  const delayed = Promise.withResolvers<AppPage>()
  const refreshed = Promise.withResolvers<AppPage>()
  const original = row('one', { private: 23, n: 6 })
  const updated = { ...row('one', { n: 7 }), version: 3 }
  let queries = 0
  const pager = recordPager(
    {
      query: async () => {
        queries++
        if (queries === 1) return page([original])
        return queries === 2 ? delayed.promise : refreshed.promise
      },
      write: async (_app, operations) => {
        writes.push(...operations)
        return { ids: {}, records: [updated] }
      },
    },
    4,
    'cards',
    new AbortController().signal
  )
  await pager.refresh()
  const loading = pager.refresh()
  const update = { op: 'update', id: 'one', version: 2, values: { n: 7 } } as const
  const save = pager.save(update)
  expect(await pager.save(update)).toBe(false)
  expect(await save).toBe(true)
  delayed.resolve(page([original]))
  await loading
  expect(writes).toEqual([update])
  expect(pager.store.getState().records).toEqual([updated])
  refreshed.resolve(page([updated]))
  await refreshed.promise
})

test('version conflicts surface unchanged, a 404 clears records and signing out aborts a pending write', async () => {
  const session = new AbortController()
  const wait = Promise.withResolvers<{ records: AppRecord[]; ids: Record<string, string> }>()
  let signal: AbortSignal | undefined
  let denied = false
  const pager = recordPager(
    {
      query: async () => {
        if (denied) throw new ApiError('Not found', 404)
        return page([row('one')])
      },
      write: async (_app, operations, abort) => {
        if (operations[0].op === 'delete') throw new Refused(conflict('Version changed'))
        signal = abort
        return wait.promise
      },
    },
    4,
    'cards',
    session.signal
  )
  const disconnect = pager.connect()
  await pager.reload()
  await expect(pager.save({ op: 'delete', id: 'one', version: 2 })).rejects.toThrow(
    'Version changed'
  )
  expect(pager.store.getState().saving).toBe(false)
  denied = true
  await pager.refresh()
  expect(pager.store.getState()).toMatchObject({ records: [], error: null })
  const save = pager.save({ op: 'create', collection: 'cards', values: {} })
  session.abort()
  expect(signal?.aborted).toBe(true)
  wait.resolve({ records: [row('private')], ids: {} })
  expect(await save).toBe(false)
  expect(pager.store.getState().records).toEqual([])
  disconnect()
})

test('drafts only patch changed fields, distinguish zero, false and removal, and preserve documents', () => {
  const fields: Field[] = [
    { name: 'name', type: 'text', required: true },
    { name: 'done', type: 'bool', required: true },
    { name: 'n', type: 'number' },
    { name: 'label', type: 'text', default: 'default' },
    { name: 'notes', type: 'doc', doc: { kind: 'sheet' } },
  ]
  const original = row('one', { name: 'Test', done: true, n: 4, ignored: 10, label: 'old' })
  const notes = { tabs: [] }
  expect(
    recordPatch(
      fields,
      { name: 'Test', n: '0', done: 'false', label: '', ignored: 12, notes },
      original
    )
  ).toEqual({ values: { n: 0, done: false, label: null, notes }, errors: {} })
  expect(recordPatch(fields, { name: 'X', done: 'false' })).toEqual({
    values: { name: 'X', done: false },
    errors: {},
  })
  expect(recordPatch(fields, { name: 'X', done: 'true' }, original).values).toEqual({ name: 'X' })
})

test('date input keeps milliseconds and validation handles bounds, code points and structured JSON', () => {
  const date = { name: 'due', type: 'time' }
  const ms = 1_810_135_678_912
  expect(recordPatch([date], { due: draftInput(date, ms) }).values.due).toBe(ms)
  const fields: Field[] = [
    { name: 'n', type: 'number', min: -5, max: 25 },
    { name: 'name', type: 'text', required: true, max: 1 },
    { name: 'o', type: 'object' },
    { name: 'a', type: 'list', max: 2 },
  ]
  for (const n of ['Infinity', '-6', '26', '1e309', 'NaN']) {
    const { errors } = recordPatch(fields, { n, name: 'too long', o: '[]', a: '[1,2,3]' })
    expect(Object.keys(errors)).toEqual(['n', 'name', 'o', 'a'])
  }
  expect(recordPatch(fields, { name: '💭', a: '[0,false]', o: '{"key":2}' })).toEqual({
    values: { name: '💭', a: [0, false], o: { key: 2 } },
    errors: {},
  })
})

test('masked defaults never reappear in titles, aggregates, CSV or JSON', () => {
  const group = { name: 'label', type: 'text' }
  const grade = { name: 'grade', label: 'Grade', type: 'number', default: 900 }
  const collection: Collection = {
    name: 'cards',
    title: 'grade',
    fields: [grade, group],
    see: 'true',
    create: 'true',
    delete: 'false',
    update: [],
    see_fields: [{ fields: ['grade', 'author'], rule: 'false' }],
  }
  const rows = [row('one', { label: ' =1+2' }), row('two', { label: 'x"y,z\nline' })]
  expect(visibleFields(collection, rows)).toEqual([group])
  expect(recordTitle(collection, rows[0])).toBe('one')
  expect(chartValues(rows, group, grade)).toEqual([])
  for (const format of ['csv', 'json'] as const) {
    const text = exportPage(collection, rows, format)
    expect(text).toContain('Anonymous')
    expect(text).not.toContain('grade')
    expect(text).not.toContain('900')
  }
  const csv = exportPage(collection, rows, 'csv')
  expect(csv).toContain(`"' =1+2"`)
  expect(csv).toContain('"x""y,z\nline"')
  expect(rows[0].author).toBe('')
})

test('create restarts at the top, delete sends the viewed version, and each write refreshes the list', async () => {
  const writes: AppWrite[] = []
  const queries: AppQuery[] = []
  const created = row('one', { name: 'New' })
  const pager = recordPager(
    {
      query: async (_app, query) => {
        queries.push(query)
        return writes.length === 1 ? page([created]) : page([])
      },
      write: async (_app, changes) => {
        writes.push(...changes)
        return { records: changes[0].op === 'create' ? [created] : [], ids: {} }
      },
    },
    7,
    'cards',
    new AbortController().signal
  )
  await pager.search('previous filter')
  const create = { op: 'create', collection: 'cards', values: created.values } as const
  const remove = { op: 'delete', id: created.id, version: created.version } as const
  expect(await pager.save(create)).toBe(true)
  expect(pager.store.getState()).toMatchObject({
    q: '',
    records: [created],
    notice: 'Record created.',
  })
  expect(await pager.save(remove)).toBe(true)
  expect(queries.map(q => q.q)).toEqual(['previous filter', undefined, undefined])
  expect(writes).toEqual([create, remove])
  expect(pager.store.getState()).toMatchObject({ records: [], notice: 'Record deleted.' })
})

test('page filters keep false and zero distinct from missing values', () => {
  const collection: Collection = {
    name: 'cards',
    fields: [
      { name: 'done', type: 'bool' },
      { name: 'points', type: 'number' },
    ],
    see: 'true',
    create: 'true',
    delete: 'false',
    update: [],
  }
  const rows = [
    row('first', { done: false, points: 0 }),
    row('second', { done: true }),
    row('third'),
  ]
  expect(
    filterPage(collection, rows, { field: 'done', condition: 'contains', text: 'no' })
  ).toEqual([rows[0]])
  expect(filterPage(collection, rows, { field: 'done', condition: 'empty', text: '' })).toEqual([
    rows[2],
  ])
  expect(filterPage(collection, rows, { field: 'points', condition: 'filled', text: '' })).toEqual([
    rows[0],
  ])
})
