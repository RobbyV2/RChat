import { expect, test } from 'bun:test'
import { appClient, installedApps } from '../apps/client'
import { ops } from '../asks'
import type { InstalledApp } from '../apps/installed'
import { appTemplates } from '../apps/templates'
import { testAccount } from './test_account'

const server = 'garden'
const app: InstalledApp = {
  id: 13,
  server,
  state: 'on',
  revision: 5,
  definition: appTemplates[0],
  can_manage: true,
}

// Keep the mock at the generated operation boundary. The client must pass
// actual file bytes, revision checks and the original cancellation signal.
function setup() {
  const account = testAccount('alice')
  const client = appClient(account, server)
  const requests: { signal: AbortSignal; body?: unknown; path?: unknown; query?: unknown }[] = []
  const replies: unknown[] = []
  account.api.call = (async (operation: unknown, args: { signal: AbortSignal; body?: unknown }) => {
    expect(operation).not.toBeUndefined()
    requests.push(args)
    return replies.shift()
  }) as typeof account.api.call
  return { account, client, requests, replies }
}

test('opening a server keeps the other apps usable when one definition cannot be read', async () => {
  const { account, requests, replies } = setup()
  replies.push({
    can_manage: true,
    apps: [
      app,
      { ...app, id: 14, definition: { format: 2 } },
      { ...app, id: 15, server: 'elsewhere' },
    ],
  })
  const signal = new AbortController().signal
  const list = await installedApps(account, server, signal)
  expect(requests).toEqual([{ path: { name: server }, signal }])
  expect(list.apps.map(a => a.id)).toEqual([13])
  expect(list.canManage).toBe(true)
  expect(list.unsupported).toEqual([14, 15])
})

test('manager actions include the last observed revision and never cross a session change', async () => {
  const { account, client, requests, replies } = setup()
  replies.push(app, { ...app, state: 'paused', revision: 6 }, { ok: true })
  const added = await client.install(app.definition)
  const paused = await client.update(added, { state: 'paused' })
  await client.remove(paused)
  expect(requests[0]).toMatchObject({
    path: { name: server },
    body: { definition: app.definition },
  })
  expect(requests[1]).toMatchObject({ path: { app: 13 }, body: { state: 'paused', revision: 5 } })
  expect(requests[2]).toMatchObject({ path: { app: 13 }, query: { revision: 6 } })
  account.lifetime.endSession()
  await expect(client.remove(app)).rejects.toThrow('session has ended')
  expect(requests).toHaveLength(3)
})

test('workbook exchange preserves arbitrary bytes and binds record, field and version', async () => {
  const { client, requests, replies } = setup()
  const data = new Uint8Array([0x50, 0x4b, 0, 0xff, 1])
  const file = new Blob([data], {
    type: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  })
  replies.push({}, new Response(file))
  const stop = new AbortController()
  await client.records.sheetImport(13, 'r1', 'content', 3, file, stop.signal)
  expect(requests[0]).toMatchObject({
    path: { app: 13, book: 'r1' },
    query: { field: 'content', version: 3 },
  })
  const upload = requests[0].body
  if (!(upload instanceof Blob)) throw new Error('Expected a file upload')
  expect(upload.type).toBe('application/octet-stream')
  expect(new Uint8Array(await upload.arrayBuffer())).toEqual(data)
  stop.abort()
  expect(requests[0].signal.aborted).toBe(true)
  const saved = await client.records.sheetExport(13, 'r1', 'content')
  expect(new Uint8Array(await saved.arrayBuffer())).toEqual(data)
  expect(requests[1]).toMatchObject({
    path: { app: 13, book: 'r1' },
    query: { field: 'content', format: 'xlsx' },
  })
})

test('restoring a version names both the source checkpoint and the current record', async () => {
  const { client, requests, replies, account } = setup()
  replies.push({})
  await client.records.docRestore(13, 'r1', 'content', 4, 7)
  expect(requests).toEqual([
    {
      path: { app: 13, rec: 'r1', field: 'content', n: 4 },
      body: { version: 7 },
      signal: account.lifetime.sessionMark(),
    },
  ])
})

test('the generated client exposes app, document, spreadsheet and plugin operations', () => {
  for (const operation of [
    ops.workspace_apps,
    ops.dm_apps,
    ops.install_dm_app,
    ops.clear_dm_apps,
    ops.open_workspace,
    ops.app_export,
    ops.app_import,
    ops.app_grants,
    ops.app_grant,
    ops.app_revoke,
    ops.app_migration,
    ops.app_action,
    ops.app_share_links,
    ops.app_share_link,
    ops.app_end_share_link,
    ops.app_claim_share_link,
    ops.app_usage,
    ops.app_shrink,
    ops.app_retention,
    ops.app_links,
    ops.app_link_offer,
    ops.app_link_decide,
    ops.app_link_remote,
    ops.app_remote_access,
    ops.app_remote_manage,
    ops.remote_app_call,
    ops.app_mark,
    ops.app_unmark,
    ops.app_marks,
    ops.app_replies,
    ops.app_reply,
    ops.app_edit_reply,
    ops.app_delete_reply,
    ops.workspace_app,
    ops.install_workspace,
    ops.update_workspace,
    ops.remove_workspace,
    ops.app_query,
    ops.app_record,
    ops.app_write,
    ops.app_signals,
    ops.send_app_signal,
    ops.doc_state,
    ops.doc_edit,
    ops.doc_version,
    ops.doc_versions,
    ops.doc_restore,
    ops.doc_save,
    ops.sheet_values,
    ops.sheet_import,
    ops.sheet_export,
    ops.admin_plugins,
    ops.admin_plugins_switch,
  ]) {
    expect(operation).not.toBeUndefined()
    expect(operation.method).toMatch(/^(GET|POST|PUT|PATCH|DELETE)$/)
    expect(operation.path).toMatch(/^\//)
  }
})

test('an app update sends the preview receipt for the reviewed definition and revision', async () => {
  const { client, requests, replies } = setup()
  const definition = { ...app.definition, version: '1.2.0' }
  const impact = {
    revision: app.revision,
    changes: ['collections.notes.see'],
    default_records: 14,
    new_indexes: 2,
    risks: ['collections.notes.see'],
    confirmation: 'receipt',
  }
  replies.push(impact, { ...app, definition, revision: app.revision + 1 })
  const preview = await client.migration(app, definition)
  expect(preview).toEqual(impact)
  await client.update(app, { definition, confirmation: preview.confirmation ?? undefined })
  const changes = { revision: app.revision, definition }
  expect(requests[0]).toMatchObject({ path: { app: app.id }, body: changes })
  expect(requests[1]).toMatchObject({
    path: { app: app.id },
    body: { ...changes, confirmation: impact.confirmation },
  })
  replies.push({ ...impact, revision: 4 }, { ...impact, confirmation: undefined })
  await expect(client.migration(app, definition)).rejects.toThrow('Reopen')
  await expect(client.migration(app, definition)).rejects.toThrow('Reopen')
})

test('DM requests keep the conversation id separate and reject changed app identities', async () => {
  const { account, replies, requests } = setup()
  const client = appClient(account, 19)
  const privateApp = { ...app, server: '', dm: 19 }
  replies.push(
    { can_manage: true, apps: [privateApp, app] },
    privateApp,
    { ...privateApp, id: 14 },
    { ok: true }
  )
  const result = await installedApps(account, 19, account.lifetime.sessionMark())
  expect(result.apps).toHaveLength(1)
  expect(result.apps[0].dm).toBe(19)
  expect(result.unsupported).toEqual([app.id])
  const opened = await client.open(app.id)
  expect(opened.dm).toBe(19)
  await expect(client.open(app.id)).rejects.toThrow('different server')
  await client.clearDm()
  expect(requests[0]).toMatchObject({ path: { dm: 19 } })
  expect(requests[1]).toMatchObject({ path: { app: app.id } })
  expect(requests[3]).toMatchObject({ path: { dm: 19 }, body: { confirm: true } })
  await expect(appClient(account, server).clearDm()).rejects.toThrow('Only available in a DM.')
  expect(requests).toHaveLength(4)
})

test('generated decoders accept workspace and DM records, grants and live text snapshots', () => {
  const installed = { ...app, rollback: false }
  const list = ops.workspace_apps.ok!.parse({ can_manage: true, apps: [installed] })
  const direct = ops.dm_apps.ok!.parse({
    can_manage: true,
    apps: [{ ...installed, server: '', dm: 19 }],
  })
  expect(list.ok && list.value.apps[0].server).toBe(server)
  expect(direct.ok && direct.value.apps[0].dm).toBe(19)
  const item = {
    id: 'one',
    collection: 'cards',
    author: '',
    created_at: 0,
    updated_at: 0,
    version: 1,
    values: { title: 'A card' },
  }
  const records = { records: [item], more: false, cursor: null }
  expect(ops.app_query.ok!.parse(records).ok).toBe(true)
  expect(ops.app_export.ok!.parse({ ...records, definition: app.definition, revision: 5 }).ok).toBe(
    true
  )
  expect(ops.app_query.ok!.parse({ ...records, records: [{ ...item, values: [] }] }).ok).toBe(false)
  const grants = ops.app_grants.ok!.parse({
    grants: [{ id: 34, scope: 'one', who: 'u:alice', priv: 'view' }],
  })
  expect(grants.ok && grants.value.grants[0].priv).toBe('view')
  const text = ops.doc_state.ok!.parse({
    version: 1,
    value: 'A paragraph',
    base: 'opaque',
    state: 'hash',
    vector: 'aa',
    update: 'bb',
    reset: true,
  })
  expect(text.ok && text.value.base).toBe('opaque')
})
