import { expect, test } from 'bun:test'
import { appLinks, canConsent, linkViewer, readership, type Link } from '../apps/app_links'
import type { InstalledApp } from '../apps/installed'
import { appTemplates } from '../apps/templates'
import { me, summary } from './fixtures'
import { testAccount } from './test_account'

const link: Link = {
  id: 11,
  name: 'registrar',
  peer: 99,
  title: 'Registrar',
  server: 'office',
  state: 'review',
  revision: 4,
  peer_revision: 7,
  generation: 13,
  approved: false,
  peer_approved: true,
  sends: [
    {
      collection: 'work',
      into: 'results',
      fields: ['grade'],
      records: 0,
      members: 2,
      see: 'me.link("registrar") && returned',
      readers: 'me.role("Reader")',
    },
  ],
  receives: [],
}

function setup() {
  const account = testAccount('alice')
  account.store.setState(s => ({
    guest: false,
    me: me('alice', { servers: [summary('school')] }),
    settings: { ...s.settings, workspace_apps: true, app_links: true },
  }))
  const app: InstalledApp = {
    id: 5,
    revision: 4,
    state: 'on',
    server: 'school',
    can_manage: true,
    definition: appTemplates[0],
  }
  const requests: unknown[] = []
  const answers: unknown[] = []
  account.api.call = (async (_op: unknown, input: unknown) => {
    requests.push(input)
    return answers.shift()
  }) as typeof account.api.call
  const client = appLinks(account, app)
  return { client, account, app, requests, answers, signal: new AbortController().signal }
}

test('link approvals bind both revisions and the offer, with no record payload', async () => {
  const { client, requests, signal } = setup()
  expect(readership(link.sends[0].readers)).toBe('Members with the Reader role')
  expect(canConsent(link)).toBe(true)
  for (const patch of [
    { approved: true },
    { generation: 0 },
    { state: 'offered' },
    { sends: [{ ...link.sends[0], members: null }] },
    { sends: [] },
  ])
    expect(canConsent({ ...link, ...patch })).toBe(false)
  expect(() => client.decide({ ...link, revision: 3 }, 'approve', signal)).toThrow()
  expect(() => client.offer('registrar', 5, signal)).toThrow()
  await client.decide(link, 'approve', signal)
  expect(requests).toHaveLength(1)
  expect(requests[0]).toMatchObject({
    path: { app: 5, link: 11 },
    body: { decision: 'approve', revision: 4, peer_revision: 7, generation: 13 },
  })
})

test('link requests stop at membership, site, revision or session changes', async () => {
  for (const change of ['membership', 'switch', 'revision', 'session']) {
    const { account, app, client, answers, signal, requests } = setup()
    expect(linkViewer(account.store.getState(), { ...app, dm: 1 }, account.time.now())).toBeNull()
    const gate = Promise.withResolvers<unknown>()
    answers.push(gate.promise)
    const answer = client.read(signal, 'wo_1')
    if (change === 'membership') account.store.setState({ me: me('alice') })
    if (change === 'switch')
      account.store.setState(s => ({ settings: { ...s.settings, app_links: false } }))
    if (change === 'revision') app.revision++
    if (change === 'session') account.lifetime.endSession()
    gate.resolve({ owner: false, remote: false, links: [], shared_with: ['Registrar on office'] })
    await expect(answer).rejects.toThrow()
    await expect(client.read(signal)).rejects.toThrow()
    expect(requests).toHaveLength(1)
    expect(requests[0]).toMatchObject({ path: { app: 5 }, query: { record: 'wo_1' } })
  }
})

test('remote consent carries the reviewed origin and offer pair, never a record', async () => {
  const { requests, client, signal } = setup()
  const origin = 'https://other.example'
  const remote = { ...link, state: 'remote_review', origin }
  expect(() => client.offer('registrar', 99, signal, 'https://wrong.example/path')).toThrow()
  expect(() => client.offer('registrar', 99, signal, '')).toThrow()
  expect(canConsent({ ...remote, state: 'remote_stale' })).toBe(false)
  expect(canConsent({ ...remote, state: 'active' })).toBe(false)
  await client.offer('registrar', 99, signal, origin)
  await client.decide(remote, 'approve', signal)
  expect(requests).toHaveLength(2)
  expect(requests[1]).toMatchObject({
    path: { app: 5 },
    body: {
      name: 'registrar',
      peer: 99,
      origin,
      id: 11,
      generation: 13,
      decision: 'approve',
      revision: 4,
      peer_revision: 7,
    },
  })
  expect(JSON.stringify(requests)).not.toContain('grade')
})
