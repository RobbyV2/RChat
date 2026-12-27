import { expect, test } from 'bun:test'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { RecordTools } from '../../components/apps/record_tools'
import { GrantItem } from '../../components/apps/record_tools_grants'
import { ReplyItem } from '../../components/apps/record_tools_replies'
import type { AppRecord, InstalledApp } from '../apps/installed'
import {
  grantChoices,
  grantRequest,
  recordTools,
  type RecordGrant,
  type RecordReply,
} from '../apps/record_tools'
import { appTemplates } from '../apps/templates'
import { AccountProvider } from '../client/react'
import { dmWith, me, summary, user } from './fixtures'
import { testAccount } from './test_account'

const never = (): never => {
  throw new Error('Unexpected action')
}
const server = 'garden'
const reply: RecordReply = {
  id: 125,
  author: 'alice',
  version: 3,
  body: '<script>old</script>',
  created_at: 10,
}
const grant: RecordGrant = { id: 88, who: 'u:bob', scope: 'ca_8', priv: 'view' }
type Request = {
  path: Record<string, string | number>
  query?: unknown
  body?: unknown
  signal: AbortSignal
}

function setup(rule = 'true') {
  const account = testAccount('alice')
  const dms = [dmWith(4, user('bob'))]
  const login = {
    guest: false,
    settings: { ...account.store.getState().settings, workspace_apps: true, e2ee: false },
    me: me('alice', { servers: [summary(server)], dms }),
    dms,
  }
  account.store.setState(login)
  Object.assign(account.store.getInitialState(), login)
  const template = appTemplates.find(a => a.id === 'board')!
  const app: InstalledApp = {
    id: 11,
    server,
    can_manage: true,
    state: 'on',
    revision: 5,
    definition: {
      ...template,
      privileges: [{ name: 'view', label: 'View' }],
      collections: [{ ...template.collections[0], thread: { reply: rule } }],
    },
  }
  const record: AppRecord = {
    id: 'ca_8',
    author: 'bob',
    collection: 'cards',
    version: 29,
    created_at: 10,
    updated_at: 20,
    values: { title: 'Report' },
  }
  const requests: Request[] = []
  const answers: unknown[] = []
  account.api.call = (async (operation: unknown, args: Request) => {
    expect(operation).not.toBeUndefined()
    requests.push(args)
    return answers.shift()
  }) as typeof account.api.call
  const tools = recordTools(account, app, record)
  const context = { tools, app, record, withdraw: never }
  const panel = (installed = app) =>
    html(
      <AccountProvider session={account}>
        <RecordTools app={installed} record={record} />
      </AccountProvider>
    )
  return {
    account,
    app,
    record,
    requests,
    answers,
    tools,
    context,
    panel,
    signal: new AbortController().signal,
  }
}

test('record tools are on demand, with no manager controls in DMs or inactive apps', () => {
  const { app, panel, requests } = setup()
  const controls = panel()
  for (const label of ['Show private marks', 'Show replies', 'Show record access'])
    expect(controls).toContain(label)
  expect(panel({ ...app, can_manage: false })).not.toContain('record access')
  const dm = panel({ ...app, dm: 4, server: '' })
  expect(dm).not.toContain('record access')
  expect(dm).toContain('private marks')
  expect(panel({ ...app, state: 'paused' })).toBe('')
  expect(panel({ ...app, state: 'removed' })).toBe('')
  delete app.definition.collections[0].thread
  delete app.definition.privileges
  expect(panel()).not.toMatch(/replies|record access/)
  expect(requests).toHaveLength(0)
})

test('a withheld identity or a different author never gets reply actions, even for a manager', () => {
  const { context } = setup()
  const render = (author: string) =>
    html(
      <ReplyItem
        reply={{ ...reply, author }}
        context={context}
        busy={false}
        change={never}
        removed={never}
      />
    )
  expect(render('alice')).toContain('Edit reply')
  expect(render('alice')).toContain('Delete reply')
  expect(render('bob')).not.toMatch(/Edit reply|Delete reply/)
  const anonymous = render('')
  expect(anonymous).toContain('Anonymous')
  expect(anonymous).toContain('&lt;script&gt;')
  expect(anonymous).not.toMatch(/<script>|Edit reply|Delete reply/)
})

test('only active and supported individual grants on this record can be revoked', async () => {
  const { context, tools, signal, requests } = setup()
  const render = (row: RecordGrant) =>
    html(<GrantItem context={context} grant={row} busy={false} revoke={never} />)
  expect(render(grant)).toContain('Revoke access')
  expect(render({ ...grant, who: '' })).toContain('Anonymous')
  for (const bad of [
    { ...grant, who: '' },
    { ...grant, who: 'u:' },
    { ...grant, who: 'r:teachers' },
    { ...grant, who: 'u:user@remote.test' },
    { ...grant, priv: 'unknown' },
    { ...grant, scope: 'ca_9' },
    { ...grant, expires: 1 },
    { ...grant, id: 0 },
  ]) {
    expect(render(bad)).not.toContain('Revoke access')
    await expect(tools.revoke(bad, signal)).rejects.toThrow()
  }
  expect(requests).toHaveLength(0)
})

test('marks only report absence at the end, and never return other marked record data', async () => {
  const { tools, record, requests, answers, signal } = setup()
  answers.push(
    { records: [], cursor: 'scan', more: true },
    { records: [{ ...record, id: 'private' }], cursor: 'more', more: true },
    { records: [record], more: false },
    { records: [], more: false }
  )
  expect(await tools.mark('star', undefined, signal)).toEqual({ cursor: 'scan' })
  expect(await tools.mark('star', 'scan', signal)).toEqual({ cursor: 'more' })
  expect(await tools.mark('star', 'more', signal)).toEqual({ marked: true })
  expect(await tools.mark('read', undefined, signal)).toEqual({ marked: false })
  expect(requests[1]).toMatchObject({ path: { app: 11, kind: 'star' }, query: { cursor: 'scan' } })
  await tools.setMark('star', true, signal)
  await tools.setMark('read', false, signal)
  expect(requests[4].path).toEqual({ app: 11, id: 'ca_8', kind: 'star' })
  expect(requests[5].path).toEqual({ app: 11, id: 'ca_8', kind: 'read' })
})

test('reply changes bind the displayed reply version, independent of the record version', async () => {
  const { tools, requests, answers, signal } = setup()
  answers.push({ replies: [reply], more: false, cursor: null })
  expect(await tools.replies('page2', signal)).toEqual({
    replies: [reply],
    more: false,
    cursor: null,
  })
  await tools.post('First reply', signal)
  await tools.edit(reply, 'Updated', signal)
  await tools.remove(reply, signal)
  const parent = { app: 11, id: 'ca_8' }
  const path = { ...parent, reply: 125 }
  expect(requests[0]).toMatchObject({ path: parent, query: { cursor: 'page2' } })
  expect(requests[1]).toMatchObject({ path: parent, body: { body: 'First reply' } })
  expect(requests[2]).toMatchObject({ path, body: { version: 3, body: 'Updated' } })
  expect(requests[3]).toMatchObject({ path, query: { version: 3 } })
  await expect(tools.post(' ', signal)).rejects.toThrow()
  await expect(tools.edit({ ...reply, author: '' }, 'text', signal)).rejects.toThrow()
  await expect(tools.remove({ ...reply, author: 'bob' }, signal)).rejects.toThrow()
  expect(requests).toHaveLength(4)
})

test('read-only threads keep their list and withhold all mutations', async () => {
  const { app, record, tools, account, signal, requests, answers } = setup('false')
  answers.push({ replies: [reply], more: false, cursor: null })
  expect((await tools.replies(undefined, signal)).replies).toHaveLength(1)
  expect(tools.writable).toBe(false)
  await expect(tools.post('No', signal)).rejects.toThrow()
  await expect(tools.edit(reply, 'No', signal)).rejects.toThrow()
  await expect(tools.remove(reply, signal)).rejects.toThrow()
  app.definition.collections[0].thread = { reply: 'author == me' }
  expect(recordTools(account, app, { ...record, author: '' }).writable).toBe(false)
  expect(recordTools(account, app, { ...record, author: 'alice' }).writable).toBe(true)
  app.definition.collections[0].thread = { reply: 'me.admin' }
  expect(recordTools(account, app, record).writable).toBe(true)
  expect(recordTools(account, { ...app, can_manage: false }, record).writable).toBe(false)
  expect(requests).toHaveLength(1)
})

test('grant membership, scope, local time and the 365 day ceiling are checked before sending', async () => {
  const { tools, requests, answers, signal, app, account, record } = setup()
  const now = account.time.now()
  const until = now + 3600000
  const request = grantRequest(' bob ', 'view', new Date(until).toISOString(), now)
  expect(request).toEqual({ who: 'u:bob', priv: 'view', expires: until })
  expect(grantRequest('bob', 'view', '', now)).toEqual({ who: 'u:bob', priv: 'view' })
  for (const name of ['', 'user@remote.test', 'name\u202ewithdirection'])
    expect(() => grantRequest(name, 'view', '', now)).toThrow()
  for (const date of [
    'wrong',
    new Date(now).toISOString(),
    new Date(now + 366 * 86400000).toISOString(),
  ])
    expect(() => grantRequest('bob', 'view', date, now)).toThrow()
  answers.push({ grants: [grant, { ...grant, scope: 'ca_9' }] }, grant, { ok: true })
  expect(await tools.grants(87, signal)).toEqual([grant])
  await tools.grant(request, signal)
  await tools.revoke(grant, signal)
  expect(requests[0]).toMatchObject({ path: { app: 11 }, query: { scope: 'ca_8', after: 87 } })
  expect(requests[1]).toMatchObject({ path: { app: 11 }, body: { ...request, scope: 'ca_8' } })
  expect(requests[2].path).toEqual({ app: 11, id: 88 })
  await expect(tools.grant({ ...request, priv: 'unknown' }, signal)).rejects.toThrow()
  for (const other of [
    { ...app, dm: 4 },
    { ...app, can_manage: false },
  ]) {
    expect(grantChoices(other)).toEqual([])
    await expect(recordTools(account, other, record).grants(undefined, signal)).rejects.toThrow()
  }
  expect(requests).toHaveLength(3)
})

test('ending the account or closing the disclosure rejects stale replies even when transport ignores abort', async () => {
  for (const end of [
    'session',
    'panel',
    'record',
    'revision',
    'membership',
    'guest',
    'withheld',
    'manager',
  ] as const) {
    const { account, app, record, tools, requests, answers } = setup()
    const gate = Promise.withResolvers<unknown>()
    const controller = new AbortController()
    answers.push(gate.promise)
    const response = tools.replies(undefined, controller.signal)
    expect(requests).toHaveLength(1)
    if (end === 'session') account.lifetime.endSession()
    if (end === 'panel') controller.abort()
    if (end === 'record') record.version += 1
    if (end === 'revision') app.revision += 1
    if (end === 'membership') account.store.setState({ me: me('alice') })
    if (end === 'guest') account.store.setState({ guest: true })
    if (end === 'withheld') record.author = ''
    if (end === 'manager') app.can_manage = false
    gate.resolve({ replies: [reply], more: false, cursor: null })
    await expect(response).rejects.toThrow()
    if (end === 'session' || end === 'panel') expect(requests[0].signal.aborted).toBe(true)
    await expect(tools.setMark('star', true, controller.signal)).rejects.toThrow()
    expect(requests).toHaveLength(1)
  }
})

test('closing a DM or selecting encryption invalidates its pending tools and prevents new writes', async () => {
  const { app, record, account, signal, requests } = setup()
  const dm = { ...app, dm: 4, server: '' }
  const tools = recordTools(account, dm, record)
  expect(tools.viewer).toBe('alice')
  account.store.setState(s => ({
    e2ee: { ...s.e2ee, modes: { ...s.e2ee.modes, dms: { 4: { encrypt: true, ever: false } } } },
  }))
  await expect(tools.post('No', signal)).rejects.toThrow()
  expect(recordTools(account, dm, record).viewer).toBeNull()
  account.store.setState(s => ({
    dms: [],
    e2ee: { ...s.e2ee, modes: { ...s.e2ee.modes, dms: {} } },
  }))
  await expect(tools.setMark('read', true, signal)).rejects.toThrow()
  expect(requests).toHaveLength(0)
})

test('a masked parent record cannot expose an old reply username or its edit controls', async () => {
  const { app, record, account, signal, requests } = setup()
  const hidden = { ...record, author: '' }
  const tools = recordTools(account, app, hidden)
  const context = { app, record: hidden, tools, withdraw: never }
  const markup = html(
    <ReplyItem context={context} reply={reply} busy={false} change={never} removed={never} />
  )
  expect(markup).toContain('Anonymous')
  expect(markup).not.toMatch(/alice|Edit reply|Delete reply/)
  await expect(tools.remove(reply, signal)).rejects.toThrow()
  await expect(tools.edit(reply, 'No', signal)).rejects.toThrow()
  expect(requests).toHaveLength(0)
})
