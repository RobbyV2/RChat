import { expect, test } from 'bun:test'
import { ApiError } from '../api'
import { ops } from '../asks'
import { appClient } from '../apps/client'
import type { InstalledApp } from '../apps/installed'
import { previewFor } from '../apps/preview'
import { appTemplates } from '../apps/templates'
import { visitWorkspace, workspaceTarget } from '../apps/workspace_visit'
import { dmWith, drain, me, summary, user } from './fixtures'
import { answerPrompt } from './helpers/viewing'
import { testAccount } from './test_account'

function setup(dm?: number) {
  const owner = testAccount('reader')
  const server = dm ? '' : 'garden'
  const app: InstalledApp = {
    id: 42,
    revision: 3,
    definition: appTemplates[0],
    server,
    dm,
    can_manage: !!dm,
    state: 'on',
  }
  owner.store.setState(s => ({
    guest: false,
    settings: { ...s.settings, workspace_apps: true, e2ee: false },
    me: me('reader', { servers: [summary('garden')] }),
    dms: dm ? [dmWith(dm, user('bob'))] : [],
    activeDialog: { kind: 'app_preview', server, dm, workspace: true },
  }))
  const requests: { op: unknown; signal: AbortSignal }[] = []
  const replies: unknown[] = []
  const events: string[] = []
  owner.api.call = (async (op: unknown, { signal }: { signal: AbortSignal }) => {
    requests.push({ op, signal })
    const next = replies.shift() ?? app
    if (next instanceof Error) throw next
    return next
  }) as typeof owner.api.call
  const client = appClient(owner, dm ?? server)
  const target = workspaceTarget(owner, 'reader', app)
  const start = () =>
    visitWorkspace(
      owner,
      app,
      client,
      () => events.push('open'),
      error => events.push(error ?? 'back')
    )
  return { owner, app, target, start, events, requests, replies, viewing: owner.viewing }
}

test('server and DM visits ask before opening, including after leaving a one-time visit', async () => {
  for (const dm of [undefined, 5]) {
    const { owner, start, target, viewing, requests, events } = setup(dm)
    previewFor(owner)
    const cancelled = start()
    expect(viewing.useViewing.getState().prompt?.target).toEqual(target)
    await cancelled.refresh()
    answerPrompt(viewing, false)
    await drain()
    expect(requests).toHaveLength(0)
    expect(events).toEqual(['back'])
    const visit = start()
    answerPrompt(viewing, true)
    await drain()
    owner.store.setState({ streamer: false })
    expect(requests.map(r => r.op)).toEqual([ops.open_workspace])
    expect(events).toEqual(['back', 'open'])
    expect(!!viewing.canView(target)).toBe(true)
    visit.close()
    expect(viewing.canView(target)).toBeNull()
    const next = start()
    const stale = viewing.useViewing.getState().prompt
    expect(stale?.target).toEqual(target)
    next.close()
    answerPrompt(viewing, true, true, stale)
    await drain()
    expect(requests).toHaveLength(1)
    expect(viewing.canView(target)).toBeNull()
  }
})

test('remembering stays with this account, place, publisher, installation and revision until forgotten', async () => {
  const { start, owner, app, viewing, events, target } = setup()
  const visit = start()
  answerPrompt(viewing, true, true)
  await drain()
  visit.close()
  const again = start()
  await drain()
  expect(events).toEqual(['open', 'open'])
  expect(viewing.useViewing.getState().prompt).toBeNull()
  for (const other of [
    workspaceTarget(owner, 'another', app),
    workspaceTarget(testAccount('reader', 'https://other.test'), 'reader', app),
    ...[
      { id: 43 },
      { server: 'field' },
      { server: '', dm: 5 },
      { revision: 4 },
      { definition: { ...app.definition, author: { name: 'Another author' } } },
    ].map(change => workspaceTarget(owner, 'reader', { ...app, ...change })),
  ])
    expect(viewing.canView(other)).toBeNull()
  viewing.forgetViewing(target)
  expect(events.at(-1)).toBe('back')
  expect(viewing.canView(target)).toBeNull()
  again.close()
})

test('a changed app cannot mount and a revoked visit discards even a late successful open', async () => {
  for (const mode of ['update', 'forget', 'membership', 'sign out', 'expired', 'signed out']) {
    const { owner, app, start, target, viewing, requests, replies, events } = setup()
    const late = Promise.withResolvers<InstalledApp>()
    replies.push(late.promise)
    const visit = start()
    answerPrompt(viewing, true)
    await drain()
    expect(requests).toHaveLength(1)
    if (mode === 'forget') viewing.forgetViewing(target)
    if (mode === 'membership') owner.store.setState({ me: me('reader') })
    if (mode === 'sign out') owner.lifetime.endSession()
    if (mode === 'expired') owner.store.setState({ authExpired: true })
    if (mode === 'signed out') owner.store.setState({ signedOut: true })
    late.resolve(mode === 'update' ? { ...app, revision: app.revision + 1 } : app)
    await drain()
    expect(requests[0].signal.aborted).toBe(true)
    expect(events).toHaveLength(1)
    expect(events[0]).not.toBe('open')
    expect(viewing.canView(target)).toBeNull()
    visit.close()
  }
})

test('rechecking preserves drafts through an outage, then closes paused, changed and revoked apps', async () => {
  for (const change of [{ state: 'paused' }, { revision: 9 }, { can_manage: true }, null]) {
    const { app, start, viewing, requests, replies, events } = setup()
    const visit = start()
    answerPrompt(viewing, true)
    await drain()
    replies.push(
      new TypeError('offline'),
      change ? { ...app, ...change } : new ApiError('gone', 404)
    )
    await visit.refresh()
    expect(events).toEqual(['open'])
    await visit.refresh()
    expect(events).toHaveLength(2)
    expect(requests.map(r => r.op)).toEqual([
      ops.open_workspace,
      ops.workspace_app,
      ops.workspace_app,
    ])
    expect(requests.every(r => r.signal.aborted)).toBe(true)
    visit.close()
  }
})
