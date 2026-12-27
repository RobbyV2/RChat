import { expect, test } from 'bun:test'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { writePluginPackage } from '@rchat/plugin/package_writer'
import {
  FieldMappings,
  FormerMembers,
  TransferReview,
} from '../../components/apps/exchange_mapping'
import { ExchangePanel } from '../../components/apps/exchange'
import { exchangeClient } from '../apps/exchange'
import { exportFile, readExchange } from '../apps/exchange_file'
import { fieldMaps, mapCollection, migrationPlan } from '../apps/exchange_migration'
import { destinationMember } from '../apps/exchange_members'
import { jsonSource } from '../apps/exchange_rows'
import type { AppRecord, AppDefinition, InstalledApp } from '../apps/installed'
import { collectionPage, newCollection } from '../apps/templates'
import { ops } from '../asks'
import { readArchive } from '../packages/archive'
import { canonicalData } from '../packages/value'
import { digestHex } from '../sha256'
import { me, summary } from './fixtures'
import { testAccount } from './test_account'

const source = newCollection('issues', 'Issues', [
  { name: 'subject', type: 'text', required: true },
  { name: 'assigned', type: 'user' },
  { name: 'member_text', type: 'text' },
  {
    name: 'team',
    type: 'list',
    of: {
      name: 'entry',
      type: 'object',
      fields: [
        { name: 'person', type: 'user' },
        { name: 'note', type: 'text' },
      ],
    },
  },
  { name: 'category', type: 'role' },
  { name: 'hidden', type: 'text' },
])
const original: AppDefinition = {
  format: 1,
  id: 'support-tools',
  name: 'Task list',
  author: { name: 'Example' },
  version: '1.0.0',
  collections: [{ ...source, see_fields: [{ fields: ['hidden'], rule: 'false' }] }],
  pages: [collectionPage(source)],
  roles: [{ name: 'Manager', label: 'Manager', bind: 'admins' }],
  privileges: [{ name: 'read', label: 'View tasks' }],
}
const target: AppDefinition = {
  ...original,
  version: '2.0.0',
  collections: [{ ...source, see: 'true', limits: { records: 5 } }],
}
const member = destinationMember('alice', 'https://home.example')!
const record: AppRecord = {
  id: 'is_001',
  version: 5,
  author: 'private-author',
  created_at: 111,
  updated_at: 123,
  collection: source.name,
  values: {
    subject: 'Review',
    assigned: 'alice',
    team: [
      { person: 'alice@home.example', note: 'alice' },
      { person: 'bob', note: 'user@else.test' },
    ],
    category: 'Manager',
  },
}

async function full(destination = target, origin = 'https://old.example') {
  const output = exportFile(
    original,
    [{ collection: source, records: [record] }],
    'full',
    123,
    origin
  )
  return readExchange(new File([output.file], output.name), destination, destination.collections[0])
}

test('a manager transfer carries the checked definition and visible data, keeps ordinary text and excludes record attribution', async () => {
  const input = await full()
  expect(input.package?.kind).toBe('full')
  expect(input.package?.source).toEqual(original)
  expect(input.rows[0].values).toEqual({
    subject: 'Review',
    assigned: 'alice@old.example',
    team: [
      { person: 'alice@home.example', note: 'alice' },
      { person: 'bob@old.example', note: 'user@else.test' },
    ],
    category: 'Manager',
  })
  expect(JSON.stringify(input.rows)).not.toContain('private-author')
  const plan = migrationPlan(input, fieldMaps(input, target), target, member, false)
  expect(plan.rows[0].values).toEqual({
    subject: 'Review',
    team: [{ note: 'alice' }, { note: 'user@else.test' }],
  })
  expect(plan.former.map(f => f.label)).toEqual([
    'alice@old.example',
    'alice@home.example',
    'bob@old.example',
  ])
  expect(plan.former[0].status).toBe('Former member')
  expect(plan.matches).toBe(1)
  expect(plan.losses.join(' ')).toContain('1.0.0')
  expect(plan.losses.join(' ')).toContain('More people')
  expect(plan.losses.join(' ')).toContain('Role values')
  expect(plan.blocked).toEqual([])
})

test('only explicit consent and a complete independent destination match can bind a member, even in nested objects', async () => {
  const input = await full()
  const maps = fieldMaps(input, target)
  const plan = migrationPlan(input, maps, target, member, true)
  expect(plan.linkedAddress).toBe('alice@home.example')
  expect(plan.rows[0].values).toEqual({
    subject: 'Review',
    team: [{ person: 'alice', note: 'alice' }, { note: 'user@else.test' }],
  })
  expect(plan.former.map(f => f.label)).toEqual(['alice@old.example', 'bob@old.example'])
  const peer = {
    ...input,
    package: { ...input.package!, from: { engine: 'local', place: 'p2p' as const } },
  }
  expect(migrationPlan(peer, maps, target, member, true).matches).toBe(0)
  expect(migrationPlan(input, maps, target, null, true).matches).toBe(0)
  for (const inputId of [
    'alice',
    'bob@home.example',
    'alice@home.example.evil',
    'alice@home.example:8443',
    'alice@other.example',
    'alice@home.example@home.example',
  ]) {
    const raw = jsonSource(JSON.stringify([{ subject: 'Check', assigned: inputId }]), source)
    const result = migrationPlan(raw, fieldMaps(raw, target), target, member, true)
    expect(result.rows[0].values).toEqual({ subject: 'Check' })
    expect(result.former.map(f => f.label)).toEqual([inputId])
  }
})

test('manual collection and column mapping keeps former member names only in an explicit text destination', async () => {
  const renamed = newCollection('tasks', 'Tasks', [
    { name: 'title', type: 'text', required: true },
    { name: 'former', type: 'text' },
  ])
  const destination = { ...target, collections: [renamed], pages: [collectionPage(renamed)] }
  const input = await full(destination)
  const [blank] = fieldMaps(input, destination)
  expect(blank.target).toBe('')
  expect(() => migrationPlan(input, [blank], destination, member, false)).toThrow('destination')
  const mapped = mapCollection(input, blank.source, blank.columns, renamed)
  mapped.fields = mapped.columns.map(k =>
    k === 'subject' ? 'title' : k === 'assigned' ? 'former' : ''
  )
  const result = migrationPlan(input, [mapped], destination, member, false)
  expect(result.rows[0]).toEqual({
    cid: 'is_001',
    collection: 'tasks',
    values: { title: 'Review', former: 'Former member — alice@old.example' },
  })
  expect(result.former[0].keptAsText).toBe(true)
  expect(result.losses.join(' ')).toContain('skips 2')
  expect(result.blocked).toEqual([])
  const duplicate = { ...mapped, fields: mapped.fields.map(k => (k ? 'title' : '')) }
  expect(() => migrationPlan(input, [duplicate], destination, member, false)).toThrow(
    'distinct field'
  )
})

test('destination compatibility flags mandatory member loss, limits, outside references, retention and automatic links', async () => {
  const input = await full()
  const c = {
    ...source,
    fields: source.fields.map(f => (f.name === 'assigned' ? { ...f, required: true } : f)),
    limits: { record_kib: 1, records: 1 },
    prune: { keep: 'newest' as const, n: 1 },
    emits: [{ on: ['create' as const], link: 'outside' }],
  }
  const destination = { ...target, collections: [c] }
  input.rows.push({ ...input.rows[0], id: 'is_2', values: { subject: 'x'.repeat(1200) } })
  const plan = migrationPlan(input, fieldMaps(input, destination), destination, member, true)
  const issues = plan.blocked.join(' ')
  expect(issues).toContain('verified member')
  expect(issues).toContain('1 KiB')
  expect(issues).toContain('record limit (1)')
  expect(plan.losses.join(' ')).toContain('retention')
  expect(plan.losses.join(' ')).toContain('trigger')
  const refs = newCollection('comments', 'Comments', [
    { name: 'parent', type: 'ref', ref: 'comments' },
  ])
  const app = { ...target, collections: [refs] }
  const rows = {
    ...jsonSource('[{"parent":"outside"}]', refs),
    package: { source: app, kind: 'full' as const, grants: false },
  }
  expect(migrationPlan(rows, fieldMaps(rows, app), app, member, false).blocked.join(' ')).toContain(
    'outside'
  )
})

test('unsigned package metadata and grant payloads never become record values or destination authorities', async () => {
  const { file, name } = exportFile(
    original,
    [{ collection: source, records: [record] }],
    'full',
    23,
    'https://old.example'
  )
  const files = await readArchive(new Uint8Array(await file.arrayBuffer()), {
    entries: 3,
    packed: 100000,
    unpacked: 100000,
    maxFile: () => 100000,
  })
  files.delete('manifest.json')
  files.set('grants.jsonl', canonicalData({ who: 'forged-admin', priv: 'owner' }))
  const hashes = Object.fromEntries(Array.from(files, ([key, body]) => [key, digestHex(body)]))
  function pack(changes = {}) {
    const manifest = canonicalData({
      format: 1,
      kind: 'full',
      app: target.id,
      version: original.version,
      created: 0,
      files: hashes,
      members: ['administrator', 'alice@home.example'],
      ...changes,
    })
    return new File(
      [
        writePluginPackage([
          ...Array.from(files, ([name, body]) => ({ name, body })),
          { name: 'manifest.json', body: manifest },
        ]),
      ],
      name
    )
  }
  const input = await readExchange(pack(), target, source)
  const plan = migrationPlan(input, fieldMaps(input, target), target, member, false)
  expect(plan.losses.join(' ')).toContain('grants')
  expect(JSON.stringify(plan.rows)).not.toContain('forged-admin')
  expect(JSON.stringify(plan.rows)).not.toContain('administrator')
  await expect(readExchange(pack({ version: target.version }), target, source)).rejects.toThrow(
    'does not match'
  )
  await expect(readExchange(pack({ app: 'wrong' }), target, source)).rejects.toThrow()
  files.set('app.json', canonicalData(target))
  await expect(readExchange(pack(), target, source)).rejects.toThrow('hashes')
})

test('manager export and member binding use the current session and never probe a directory', async () => {
  const account = testAccount('alice', 'https://home.example')
  account.store.setState(s => ({
    me: me('alice', { servers: [summary('club')] }),
    settings: { ...s.settings, workspace_apps: true },
  }))
  expect(ops.app_export).not.toBeUndefined()
  expect(ops.app_import).not.toBeUndefined()
  const app: InstalledApp = {
    id: 21,
    server: 'club',
    revision: 1,
    definition: original,
    state: 'on',
    can_manage: false,
  }
  const calls: unknown[] = []
  account.api.call = (async (op: unknown): Promise<unknown> => {
    calls.push(op)
    if (op === ops.app_export)
      return { definition: original, revision: 1, records: [record], more: false, cursor: null }
    if (op === ops.app_import) return { dry_run: true, imported: 1, ids: {} }
    throw new Error('Unexpected operation')
  }) as typeof account.api.call
  const client = () => exchangeClient(account, app, new AbortController().signal, () => true)
  const row = { collection: 'issues', cid: 'from_file', values: { assigned: 'alice' } }
  await expect(client().download('full')).rejects.toThrow('manager')
  await expect(client().preview([row])).rejects.toThrow('explicitly matched')
  await expect(client().preview([row], 'alice@old.example')).rejects.toThrow()
  await expect(
    client().preview([{ ...row, values: { assigned: 'bob' } }], member.address)
  ).rejects.toThrow()
  await expect(client().preview([{ ...row, values: { category: 'Manager' } }])).rejects.toThrow(
    'role'
  )
  expect(calls.length).toBe(0)
  await client().preview([row], member.address)
  app.can_manage = true
  const result = await client().download('full')
  expect(calls).toEqual([ops.app_import, ops.app_export])
  const input = await readExchange(new File([result.file], result.name), original, source)
  expect(input.rows[0].values.assigned).toBe('alice@home.example')
})

test('the interface distinguishes copying from granting access and displays compatibility before preview', async () => {
  const app: InstalledApp = {
    id: 10,
    server: 'club',
    revision: 1,
    state: 'on',
    can_manage: true,
    definition: target,
  }
  const label = 'Definition and visible data'
  expect(html(<ExchangePanel app={app} />)).toContain(label)
  expect(html(<ExchangePanel app={{ ...app, can_manage: false }} />)).not.toContain(label)
  const input = await full()
  const maps = fieldMaps(input, target)
  const plan = migrationPlan(input, maps, target, member, false)
  const markup = html(
    <>
      <FieldMappings source={input} maps={maps} definition={target} change={() => {}} />
      <TransferReview
        plan={plan}
        address={member.address}
        linkSelf={false}
        setLink={() => {}}
        acknowledged={false}
        acknowledge={() => {}}
        disabled={false}
      />
      <FormerMembers entries={plan.former} save={() => {}} />
    </>
  )
  for (const line of [
    'Match file columns',
    'Destination for',
    'I reviewed',
    'Read rule',
    'alice@home.example',
    'Former member',
    'Save former-member report',
  ])
    expect(markup).toContain(line)
  expect(markup).not.toContain('private-author')
  expect(markup).not.toContain('type="checkbox" checked')
})

test('destination-required values missing from a projection block the check without filling defaults', () => {
  const input = jsonSource('[{"subject":"Visible"}]', source)
  const fields = [
    ...source.fields.map(f => (f.name === 'assigned' ? { ...f, required: true } : f)),
    { name: 'note', type: 'text', default: 'destination default' },
  ]
  const destination = { ...target, collections: [{ ...source, fields }] }
  const plan = migrationPlan(input, fieldMaps(input, destination), destination, member, true)
  expect(plan.rows[0].values).toEqual({ subject: 'Visible' })
  expect(plan.blocked.join(' ')).toContain('issues.assigned')
  expect(plan.losses.join(' ')).toContain('destination defaults')
})

test('destination choices, document limits and incompatible member-field types are checked locally', async () => {
  const c = newCollection('answers', 'Answers', [
    { name: 'choice', type: 'choice', choices: ['one'] },
    { name: 'body', type: 'doc', doc: { kind: 'rich', max_kib: 1 } },
  ])
  const input = jsonSource(JSON.stringify([{ choice: 'two', body: 'B'.repeat(1500) }]), c)
  const destination = { ...target, collections: [c] }
  const plan = migrationPlan(input, fieldMaps(input, destination), destination, member, false)
  expect(plan.blocked.join(' ')).toContain('choice unavailable')
  expect(plan.blocked.join(' ')).toContain('document limit')
  const data = await full()
  const fields = source.fields.map(f =>
    f.name === 'team' ? { ...f, of: { name: 'entry', type: 'text' } } : f
  )
  const changed = { ...target, collections: [{ ...source, fields }] }
  expect(() => migrationPlan(data, fieldMaps(data, changed), changed, member, false)).toThrow(
    'field types differ'
  )
})

test('a tampered source claiming another app version cannot turn a data import into an installation', async () => {
  const { file } = exportFile(
    original,
    [{ collection: source, records: [record] }],
    'rchat-app',
    23,
    'https://old.example'
  )
  await expect(readExchange(new File([file], 'old.rchat-app'), target, source)).rejects.toThrow(
    'exact version'
  )
  const c = { ...source, see_fields: [{ fields: ['assigned'], rule: 'false' }] }
  const { file: partial } = exportFile(
    original,
    [{ collection: c, records: [{ ...record, values: { subject: 'Only visible' } }] }],
    'full',
    456,
    'https://other.example'
  )
  const imported = await readExchange(new File([partial], 'partial.rchat-app'), target, source)
  const [map] = fieldMaps(imported, target)
  expect(map.columns).toEqual(['subject'])
  const plan = migrationPlan(imported, [map], target, member, true)
  expect(plan.rows[0].values).toEqual({ subject: 'Only visible' })
  expect(plan.former).toEqual([])
})

test('a skipped collection is explicitly disclosed and cannot redirect references to destination IDs', () => {
  const other = newCollection('notes', 'Notes', [{ name: 'topic', type: 'ref', ref: 'issues' }])
  const app = { ...target, collections: [...target.collections, other] }
  const input = {
    rows: [
      { id: 'topic1', collection: 'issues', values: { subject: 'Item' } },
      { id: 'note1', collection: 'notes', values: { topic: 'topic1' } },
    ],
    columns: [],
    csv: false,
    package: { kind: 'full' as const, source: app, grants: false },
  }
  const maps = fieldMaps(input, app)
  maps[0].target = '-'
  const plan = migrationPlan(input, maps, app, member, false)
  expect(plan.rows).toHaveLength(1)
  expect(plan.losses.join(' ')).toContain('Skipping issues')
  expect(plan.blocked.join(' ')).toContain('outside this batch')
  maps[1].target = '-'
  expect(() => migrationPlan(input, maps, app, member, false)).toThrow(
    'Keep at least one collection'
  )
})

test('flat file exports qualify member values without recovering hidden fields or record authors', async () => {
  for (const format of ['csv', 'json'] as const) {
    const output = exportFile(
      original,
      [{ collection: source, records: [record] }],
      format,
      123,
      'https://old.example'
    )
    expect(await output.file.text()).not.toContain('private-author')
    const input = await readExchange(new File([output.file], output.name), target, source)
    const plan = migrationPlan(input, fieldMaps(input, target), target, member, true)
    expect(plan.former.map(f => f.label)).toEqual(['alice@old.example', 'bob@old.example'])
    expect(plan.rows[0].values.assigned).toBeUndefined()
    expect(plan.rows[0].values.hidden).toBeUndefined()
  }
})
