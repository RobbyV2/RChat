import { expect, test } from 'bun:test'
import { ops } from '../asks'
import { exchangeClient } from '../apps/exchange'
import { MAX_UPLOAD } from '../apps/exchange_rows'
import type { InstalledApp, AppRecord } from '../apps/installed'
import { appTemplates } from '../apps/templates'
import { Refused, invalidLine } from '../refusal'
import { me, summary } from './fixtures'
import { testAccount } from './test_account'

const definition = appTemplates.find(a => a.id === 'board')!
const record: AppRecord = {
  id: 'ca_one',
  collection: 'cards',
  author: '',
  created_at: 0,
  updated_at: 0,
  version: 1,
  values: { title: 'Visible', status: 'Done' },
}
const page = { definition, revision: 4, records: [record], more: false, cursor: null }
const check = { dry_run: true, imported: 1, ids: {} }
const rows = () => [
  { collection: 'cards', cid: 'ca_one', values: { title: 'New', status: 'Doing' } },
]

type Request = { signal: AbortSignal; path: { app: number }; body?: unknown; query?: unknown }
async function refused(work: Promise<unknown>) {
  const error = await work.then(
    () => null,
    (reason: unknown) => reason
  )
  expect(error instanceof Refused).toBe(true)
  return error
}

function setup(installed = definition) {
  expect(ops.app_export).not.toBeUndefined()
  expect(ops.app_import).not.toBeUndefined()
  expect(ops.app_export).toMatchObject({ method: 'GET', path: '/apps/{app}/export' })
  expect(ops.app_import).toMatchObject({ method: 'POST', path: '/apps/{app}/import' })
  const account = testAccount('alice')
  account.store.setState(s => ({
    me: me('alice', { servers: [summary('club')] }),
    settings: { ...s.settings, workspace_apps: true },
  }))
  const app: InstalledApp = {
    id: 7,
    revision: 4,
    state: 'on',
    server: 'club',
    definition: installed,
    can_manage: false,
  }
  const calls: Request[] = []
  const replies: unknown[] = []
  const stop = new AbortController()
  const panel = { visible: true }
  account.api.call = (async (op: unknown, req: Request) => {
    expect(op).not.toBeUndefined()
    expect(op).toBe(req.body ? ops.app_import : ops.app_export)
    calls.push(req)
    const reply = replies.shift()
    if (reply instanceof Error) throw reply
    return reply
  }) as typeof account.api.call
  const client = exchangeClient(account, app, stop.signal, () => panel.visible)
  return { client, app, panel, account, calls, replies, stop }
}

test('export walks sparse pages with the bound cursor and never fills hidden fields from local data', async () => {
  const { client, calls, replies } = setup()
  replies.push(
    { ...page, more: true, cursor: 'A' },
    { ...page, records: [], more: true, cursor: 'B' },
    { ...page, records: [{ ...record, id: 'ca_two', values: { title: 'Visible too' } }] }
  )
  const { file, count } = await client.download('json', 'cards')
  expect(count).toBe(2)
  expect(calls.map(c => c.path.app)).toEqual([7, 7, 7])
  expect(calls.map(c => c.query)).toEqual([
    { collection: 'cards', limit: 100 },
    { collection: 'cards', limit: 100, cursor: 'A' },
    { collection: 'cards', limit: 100, cursor: 'B' },
  ])
  const data = JSON.parse(await file.text())
  expect(data.map((r: AppRecord) => r.values)).toEqual([record.values, { title: 'Visible too' }])
})

test('a stale revision, wrong collection, changed schema, or cursor loop prevents any download', async () => {
  for (const last of [
    { ...page, revision: 5 },
    { ...page, records: [{ ...record, collection: 'other' }] },
    { ...page, definition: { ...definition, name: 'Other' } },
    { ...page, more: true, cursor: 'A', records: [] },
    { ...page, more: true, records: [] },
  ]) {
    const { client, replies } = setup()
    replies.push({ ...page, more: true, cursor: 'A', records: [] }, last)
    await refused(client.download('rchat-app'))
  }
})

test('preview is a rollback-only request and exactly one apply can use the reviewed snapshot', async () => {
  const { client, calls, replies } = setup()
  const input = rows()
  replies.push(check, { dry_run: false, imported: 1, ids: { ca_one: 'ca_new' } })
  const review = await client.preview(input)
  expect(review.count).toBe(1)
  expect(calls).toHaveLength(1)
  expect(calls[0]).toMatchObject({
    path: { app: 7 },
    body: { revision: 4, rows: rows(), dry_run: true },
  })
  input[0].values.title = 'Changed since preview'
  expect(await review.apply()).toBe(1)
  expect(calls[1]).toMatchObject({
    path: { app: 7 },
    body: { revision: 4, rows: rows(), dry_run: false },
  })
  await refused(review.apply())
  expect(calls).toHaveLength(2)
})

test('preview verifies dry-run receipt and rejects invalid, superseded and excessive batches', async () => {
  const { client, calls, replies } = setup()
  const failure = new Refused(invalidLine('title', 'Check the record name.'))
  replies.push(
    { ...check, dry_run: false },
    { ...check, imported: 0 },
    { ...check, ids: { old: 'new' } },
    failure,
    check,
    check
  )
  for (let i = 0; i < 3; i++)
    await expect(client.preview(rows())).rejects.toThrow('Unexpected import result')
  expect(await refused(client.preview(rows()))).toBe(failure)
  const old = await client.preview(rows())
  await client.preview(rows())
  await refused(old.apply())
  await refused(client.preview([]))
  await expect(client.preview(Array.from({ length: 501 }, () => rows()[0]))).rejects.toThrow('500')
  const oversized = rows()
  oversized[0].values.title = 'a'.repeat(MAX_UPLOAD)
  await expect(client.preview(oversized)).rejects.toThrow('2 MiB')
  expect(calls).toHaveLength(6)
})

test('lost membership, closing, changing session, visibility or revision revoke a pending approval', async () => {
  for (const change of ['membership', 'close', 'session', 'hidden', 'revision']) {
    const { client, app, account, panel, calls, replies, stop } = setup()
    replies.push(check)
    const review = await client.preview(rows())
    if (change === 'close') stop.abort()
    if (change === 'session') account.lifetime.endSession()
    if (change === 'membership') account.store.setState({ me: me('alice') })
    if (change === 'revision') app.revision++
    if (change === 'hidden') panel.visible = false
    await refused(review.apply())
    expect(calls).toHaveLength(1)
  }
})

test('late responses cannot release files or continue paging after a session ends', async () => {
  const { client, account, calls, replies } = setup()
  const reply = Promise.withResolvers<typeof page>()
  replies.push(reply.promise)
  const pending = client.download('csv', 'cards')
  account.lifetime.endSession()
  expect(calls[0].signal.aborted).toBe(true)
  reply.resolve(page)
  await refused(pending)
  expect(calls).toHaveLength(1)
})

test('the server must authorize each collection of a combined data package', async () => {
  const { client, app, replies, calls } = setup()
  const office = appTemplates.find(a => a.id === 'office')!
  // Use a separate client with the multi-collection definition from the outset.
  expect(app.definition.id).toBe('board')
  replies.push({
    ...page,
    records: [{ ...record, author: 'hidden name', created_at: 100, version: 5 }],
  })
  const { file } = await client.download('json', 'cards')
  expect((await file.text()).includes('hidden name')).toBe(false)
  expect(calls).toHaveLength(1)
  const state = setup(office)
  state.replies.push(
    ...office.collections.map(() => ({ ...page, definition: office, records: [] }))
  )
  await state.client.download('rchat-app')
  expect(state.calls.map(call => call.query)).toEqual(
    office.collections.map(c => ({ collection: c.name, limit: 100 }))
  )
})

test('late dry runs cannot leave an approval after membership is lost', async () => {
  const { client, account, replies, calls } = setup()
  const result = Promise.withResolvers<typeof check>()
  replies.push(result.promise)
  const review = client.preview(rows())
  account.store.setState({ me: me('alice') })
  result.resolve(check)
  await refused(review)
  expect(calls).toHaveLength(1)
})
