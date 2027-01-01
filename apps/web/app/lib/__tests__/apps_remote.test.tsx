import { expect, test } from 'bun:test'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { RemoteJoin } from '../../components/apps/remote'
import { RemoteData } from '../../components/apps/remote_actions'
import { RemoteOwner } from '../../components/apps/remote_owner'
import type { AppRecord, InstalledApp } from '../apps/installed'
import { currentRemoteRecord, remoteDocuments, selectRemoteRecord } from '../apps/remote_drafts'
import { accessChange, type RemoteAccess } from '../apps/remote_owner'
import {
  actionReply,
  copyRemoteField,
  docKind,
  documentBody,
  nameOf,
  openReply,
  pageReply,
  remoteFields,
  remoteFieldValue,
  writeReply,
} from '../apps/remote_protocol'
import {
  remoteMember,
  remoteOwner,
  remoteScope,
  remoteTarget,
  remoteViewer,
} from '../apps/remote_scope'
import { appTemplates } from '../apps/templates'
import { AccountProvider } from '../client/react'
import { me, serverDetail, summary } from './fixtures'
import { testAccount } from './test_account'

const local = 'home.example'
const other = 'https://chat.example:8443'
const app: InstalledApp = {
  id: 3,
  revision: 9,
  state: 'on',
  server: 'art',
  can_manage: true,
  definition: { ...appTemplates[0], roles: [{ name: 'Artist' }] },
}
const access: RemoteAccess = {
  enabled: true,
  revision: 7,
  app_revision: 9,
  pending: 1,
  members: [
    { member: 'rae@chat.example', roles: ['Artist'] },
    { member: 'dev@chat.example:8443', roles: [] },
  ],
}
function account(creator = 'sam') {
  const owner = testAccount('sam', 'https://' + local)
  const login = {
    me: me('sam', { servers: [summary('art', { creator })] }),
    settings: {
      ...owner.store.getState().settings,
      workspace_apps: true,
      fed: true,
      apps_remote: true,
    },
    guest: false,
    streamer: false,
  }
  Object.assign(owner.store.getInitialState(), login)
  owner.store.setState(login)
  owner.api.call = () => {
    throw new Error('No operation should run on render')
  }
  return owner
}

test('remote app routing requires one canonical HTTPS origin and an exact positive safe integer', () => {
  expect(remoteTarget(other, '23', local)).toEqual({ origin: other, app: 23 })
  expect(remoteTarget('https://home.example:8443', '42', local).app).toBe(42)
  for (const bad of [
    'http://chat.example',
    'chat.example',
    'https://home.example',
    'https://chat.example/',
    'https://invalid.example/other',
    'https://chat.example?redirect=home',
    'https://chat.example#app',
    'https://sam@chat.example',
    'https://chat.example@home.example',
    'https://x:secret@chat.example',
    'https://chat.example:443',
    'https://chat.example:0004',
    'https://127.0.0.1',
    'https://chat.example.',
    'https://chat.example\\other',
    'https://chat.example%2f',
    'https://127.1',
    'https://localhost',
    'https://CHAT.EXAMPLE',
    'https://chat.example\n',
  ])
    expect(() => remoteTarget(bad, '23', local)).toThrow()
  for (const id of ['0', '-1', '09', '1.5', '1e2', '+42', '3x', '9007199254740992', ''])
    expect(() => remoteTarget(other, id, local)).toThrow()
})

test('qualified remote members must be exact and visible, including the non-default port', () => {
  expect(remoteMember('rae@chat.example:8443', local)).toBe('rae@chat.example:8443')
  for (const bad of [
    'rae',
    'rae@home.example',
    'Rae@chat.example',
    'rae@chat.example:443',
    'rae@chat.example/path',
    'rae@x@chat.example',
    'rae@Chat.example',
    'rae\u200b@chat.example',
    'rae\u202e@chat.example',
    'rae\u2800@chat.example',
  ])
    expect(() => remoteMember(bad, local)).toThrow()
})

test('only the current local owner gets the consent controls and the site switch gates joining', () => {
  const owner = account()
  const panel = html(
    <AccountProvider session={owner}>
      <RemoteJoin />
      <RemoteOwner app={app} />
    </AccountProvider>
  )
  expect(panel).toContain('Join an app on another instance')
  expect(panel).toContain('Remote member access')
  expect(panel).not.toContain('Confirm grant')
  const manager = account('someone')
  expect(
    html(
      <AccountProvider session={manager}>
        <RemoteOwner app={app} />
      </AccountProvider>
    )
  ).toBe('')
  const state = owner.store.getState()
  expect(remoteOwner(state, { ...app, dm: 2 }, 0)).toBeNull()
  expect(remoteOwner(state, { ...app, state: 'paused' }, 0)).toBeNull()
  expect(
    remoteOwner({ ...state, servers: { art: serverDetail('art', { creator: 'other' }) } }, app, 0)
  ).toBeNull()
  for (const key of ['fed', 'apps_remote', 'workspace_apps']) {
    const off = { ...state, settings: { ...state.settings, [key]: false } }
    expect(remoteViewer(off)).toBeNull()
    if (key !== 'workspace_apps') expect(remoteOwner(off, app, 0)).toBe('sam')
  }
  expect(remoteViewer({ ...state, authExpired: true })).toBeNull()
  expect(remoteViewer({ ...state, guest: true })).toBeNull()
  expect(remoteViewer({ ...state, streamer: true })).toBeNull()
})

test('an access review distinguishes disabling the server from revoking just one account', () => {
  const single = accessChange(app, local, access, { op: 'revoke', member: 'rae@chat.example' })
  expect(single).toEqual({
    enabled: true,
    revision: 7,
    app_revision: 9,
    members: [access.members[1]],
  })
  expect(accessChange(app, local, access, { op: 'disable' })).toEqual({
    enabled: false,
    revision: 7,
    app_revision: 9,
    members: [],
  })
  expect(
    accessChange(app, local, { ...access, enabled: false, members: [] }, { op: 'enable' })
  ).toEqual({ enabled: true, revision: 7, app_revision: 9, members: [] })
  expect(
    accessChange(app, local, access, {
      op: 'grant',
      member: 'dev@chat.example:8443',
      roles: ['Artist'],
    })
  ).toMatchObject({
    enabled: true,
    members: [access.members[0], { member: 'dev@chat.example:8443', roles: ['Artist'] }],
  })
  expect(access.members[1].roles).toEqual([])
  expect(() =>
    accessChange(app, local, access, { op: 'grant', member: 'dev@chat.example', roles: ['artist'] })
  ).toThrow()
  expect(() =>
    accessChange(app, local, access, {
      op: 'grant',
      member: 'dev@chat.example',
      roles: ['Artist', 'Artist'],
    })
  ).toThrow()
  expect(() => accessChange({ ...app, revision: 10 }, local, access, { op: 'disable' })).toThrow()
})

test('an owner transfer, logout and remote gate removal invalidate captured access', () => {
  const owner = account()
  const scope = remoteScope(owner, app)
  const member = remoteScope(owner)
  expect(scope.allowed()).toBe(true)
  let stopped = false
  const stop = scope.watch(() => {
    stopped = true
  })
  owner.store.setState({ me: me('sam', { servers: [summary('art', { creator: 'other' })] }) })
  expect(stopped).toBe(true)
  expect(scope.allowed()).toBe(false)
  expect(member.allowed()).toBe(true)
  owner.lifetime.endSession()
  expect(member.allowed()).toBe(false)
  stop()
})

test('remote descriptions, escaped fields and named operations cannot introduce an app definition or an executable element', () => {
  const open = { id: 3, name: 'Class', revision: 1, roles: [] }
  expect(openReply(open, 3)).toEqual(open)
  expect(() => openReply(open, 2)).toThrow()
  expect(() => openReply({ ...open, definition: { actions: [] } }, 3)).toThrow()
  expect(() => openReply({ ...open, plugin: 'wasm' }, 3)).toThrow()
  for (const text of [
    '{"a":1,"a":2}',
    '{"a":{"__proto__":1}}',
    '{"a":{"constructor":1}}',
    '[]',
    '{"A":1}',
  ])
    expect(() => remoteFields(text)).toThrow()
  for (const key of ['../path', '__proto__', 'constructor', 'collection/123', 'action?origin=x'])
    expect(() => nameOf(key)).toThrow()
  const data = remoteFields('{"body":"<script>bad()</script>","url":"<img src=x>"}')
  const view = html(<RemoteData value={data} />)
  expect(view).not.toMatch(/<script|<img|<a |<iframe/)
  expect(view).toContain('&lt;script&gt;')
})

test('copying a remote field into the draft preserves its value and type', () => {
  for (const value of ['sample', 'false', '007', '  text\n', '', -2.5, 0, true, false]) {
    const { type, text } = copyRemoteField(value)
    if (typeof value === 'string') expect(type).toBe('text')
    expect(remoteFieldValue(type, text)).toBe(value)
  }
  expect(copyRemoteField(undefined)).toEqual({ type: 'text', text: '' })
  expect(remoteFieldValue('clear', 'previous')).toBeNull()
  expect(() => remoteFieldValue('string', 'sample')).toThrow()
  for (const text of [' ', 'NaN', 'Infinity', '1e20'])
    expect(() => remoteFieldValue('number', text)).toThrow()
})

const row: AppRecord = {
  id: 'p1',
  collection: 'posts',
  created_at: 1,
  updated_at: 2,
  version: 1,
  author: 'bea',
  values: { title: 'First' },
}

test('a refresh can add fields to a remote record without discarding its draft', () => {
  const selected = selectRemoteRecord(row)
  const updated = { ...row, version: 2, values: { count: 3, title: 'Second' } }
  const refreshed = currentRemoteRecord([updated], selected)
  expect(refreshed.row).toBe(updated)
  expect(refreshed.selected?.generation).toBe(selected.generation)
  const reordered = { ...updated, values: { title: 'Second', count: 3 } }
  expect(currentRemoteRecord([reordered], refreshed.selected).selected).toBe(refreshed.selected)

  for (const values of [{ title: 'Second' }, { title: 'Second', body: 'New' }, { count: 3 }]) {
    const hidden = currentRemoteRecord([{ ...updated, values }], refreshed.selected)
    expect(hidden.selected?.generation).not.toBe(selected.generation)
    expect(hidden.selected?.fields).toEqual(Object.keys(values))
  }
})

test('remote drafts stay with the original record, even if its ID is reused', () => {
  const selected = selectRemoteRecord(row)
  expect(currentRemoteRecord([], selected)).toEqual({})
  for (const change of [{ collection: 'other' }, { id: 'p2' }, { created_at: 3 }])
    expect(currentRemoteRecord([{ ...row, ...change }], selected)).toEqual({})
})

test('a document draft survives unrelated field changes while its own field remains visible and has the same kind', () => {
  const original = { ...row, values: { title: 'First', body: 'Story' } }
  const field = remoteDocuments(original).fields.find(f => f.name === 'body')!
  expect(field.kind).toBe('text')
  for (const values of [{ ...original.values, count: 3 }, { body: 'Revised' }])
    expect(remoteDocuments({ ...row, version: 2, values }, field).hidden).toBe(false)
  for (const body of [null, 43, { tabs: [{ name: 'Plan', cells: [] }] }])
    expect(remoteDocuments({ ...row, values: { ...original.values, body } }, field).hidden).toBe(
      true
    )
  expect(remoteDocuments(row, field)).toEqual({
    fields: [{ name: 'title', kind: 'text' }],
    hidden: true,
  })
})

test('response checks preserve the requested collection, edited record, revision, confirmation and document shape', () => {
  const result = { records: [row], more: false, cursor: null }
  expect(pageReply(result, { collection: 'posts' })).toEqual(result)
  expect(() => pageReply(result, { collection: 'other' })).toThrow()
  expect(() => pageReply({ ...result, records: [row, row] }, { collection: 'posts' })).toThrow()
  expect(() =>
    writeReply({ ids: {}, records: [row] }, 'posts', {
      op: 'update',
      id: 'p2',
      version: 1,
      values: {},
    })
  ).toThrow()
  const receipt = { revision: 4, writes: 1, result: {}, confirmed: false }
  expect(() => actionReply(receipt, 5, false)).toThrow()
  expect(() => actionReply(receipt, 4, true)).toThrow()
  const value = { tabs: [{ name: 'Plan', cells: [{ at: 'A1', input: '3' }] }] }
  expect(docKind(value)).toBe('sheet')
  expect(docKind({ tabs: [{}] })).toBeNull()
  expect(documentBody('p1', 'body', 'sheet', 1, value, 'base')).toEqual({
    rec: 'p1',
    field: 'body',
    version: 1,
    value,
    base: 'base',
  })
  expect(() => documentBody('p1', 'body', 'scene', 1, value)).toThrow()
})
