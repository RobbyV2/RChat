import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ServerBody } from '../../components/remote/chat'
import { Membership, RemoteServers } from '../../components/remote/servers'
import { ops, sendTo } from '../asks'
import { AccountProvider } from '../client/react'
import { flush } from '../clock'
import { membershipPages, membershipRevision, messagePage, threadRoot } from '../remote/servers'
import {
  channelsOf,
  countLabel,
  historyHead,
  markRemoteRead,
  unreadThreads,
  type CountedMembership,
} from '../remote/unread'
import { msg, serverAnswer, textChannel } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const host = 'holder.test:8443'
const activity = {
  channel: 1,
  head: 19,
  read: 16,
  unread: 3,
  mentions: 1,
  threads: [
    { root: 4, head: 74, read: 48, unread: 2, mentions: 1 },
    { root: 5, head: 75, read: 75, unread: 0, mentions: 0 },
  ],
}
const row: CountedMembership = {
  host,
  server: 'club',
  state: 'active',
  reason: null,
  joined_at: 1,
  unread: 5,
  mentions: 2,
  channels: [activity, { channel: 7, head: 36, read: 34, unread: 2, mentions: 1 }],
}

test('remote badges show active membership totals and separate channel counts', () => {
  const account = testAccount('alice')
  const detail = serverAnswer('club', { channels: [textChannel(1), textChannel(7)] })
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <Membership row={row} open={() => {}} join={() => {}} />
      <ServerBody place={row} detail={detail} />
    </AccountProvider>
  )
  // Announce the server and its host together, then the activity for the whole row.
  expect(html).toContain(host)
  expect(html.indexOf('5 unread · 2 mentions')).toBeGreaterThan(html.indexOf(host))
  expect(html).toContain('#c1 · 3 unread · 1 mention')
  expect(html).toContain('#c7 · 2 unread · 1 mention')
  expect(html).toContain('Unread threads (1)')
  expect(html).toContain('Thread 4 · 2 unread · 1 mention')
  expect(html).not.toContain('Thread 5')
  expect(unreadThreads(channelsOf({ ...row, state: 'removed' }).get(1))).toEqual([])
  expect<string>(countLabel({ ...row, state: 'removed' })).toBe('')
  expect<string>(countLabel({})).toBe('')
  expect<string>(countLabel({ unread: 0, mentions: -1 })).toBe('')
})

test('the rail and open chat share fresh pages across refreshes, never across sessions', async () => {
  const account = testAccount('alice')
  const session = account.lifetime.sessionMark()
  const requests: (string | null)[] = []
  const other = { ...row, host: 'another.test' }
  const late = Promise.withResolvers<{ items: CountedMembership[]; next: null }>()
  answerOp(account.api, ops.remote_servers, ({ query }) => {
    requests.push(query?.cursor ?? null)
    if (!query?.cursor) return { items: [other], next: 'page-2' }
    if (requests.length === 4) return late.promise
    return { items: requests.length > 4 ? [{ ...row, state: 'banned' }] : [row], next: null }
  })
  const source = membershipPages(account)
  const stop = source.subscribe(() => {})
  const stopAgain = membershipPages(account).subscribe(() => {})
  await flush()
  source.get().map(page => page.more?.())
  await flush()
  expect(requests).toEqual([null, 'page-2'])
  expect(source.fresh()).toBe(true)
  membershipRevision(session).set(n => n + 1)
  await flush()
  expect(source.fresh()).toBe(false)
  source.refresh()
  await flush()
  late.resolve({ items: [row], next: null })
  await flush()
  expect(requests).toEqual([null, 'page-2', null, 'page-2', null, 'page-2'])
  expect(source.get().status).toBe('ready')
  expect(source.fresh()).toBe(true)
  source.get().map(page => {
    expect(page.items.map(m => [m.host, countLabel(m)])).toEqual([
      [other.host, '5 unread · 2 mentions'],
      [host, ''],
    ])
  })
  const state = account.store.getInitialState()
  Object.assign(state, { settings: { ...state.settings, fed: true, fed_servers_out: 'any' } })
  const markup = renderToStaticMarkup(
    <AccountProvider session={account}>
      <RemoteServers request={{ kind: 'remote_servers', place: row }} />
    </AccountProvider>
  )
  expect(markup).toContain('You were banned')
  expect(markup).not.toContain('Refresh server')
  stopAgain()
  stop()
  account.lifetime.endSession()
  expect(source.fresh()).toBe(false)
  expect(membershipPages(account)).not.toBe(source)
  expect(membershipPages(account).get().status).toBe('loading')
})

test('membership failure keeps the last list visible without permitting reads until recovery', async () => {
  const account = testAccount('alice')
  const source = membershipPages(account)
  let failure = false
  account.api.call = (async () => {
    if (failure) throw new Error('Could not reconnect')
    return { items: [row], next: null }
  }) as typeof account.api.call
  const stop = source.subscribe(() => {})
  await flush()
  failure = true
  source.refresh()
  await flush()
  expect(source.get().status).toBe('ready')
  expect(await markRemoteRead(account, host, 1, 20, source.fresh)).toBe(false)
  failure = false
  source.retry()
  expect(source.fresh()).toBe(false)
  await flush()
  expect(source.fresh()).toBe(true)
  stop()
})

test('only the live history page of the exact holder, channel and thread can advance a read', async () => {
  const account = testAccount('alice')
  const signal = account.lifetime.sessionMark()
  const calls: unknown[] = []
  account.api.call = (async (op: unknown, args: unknown) => {
    calls.push(args)
    const root = op === ops.remote_thread ? 4 : null
    return [msg(12, { thread_root_id: root }), msg(17, { thread_root_id: root })]
  }) as typeof account.api.call
  const page = (thread: number | null, cursor: string | null, pins = false) =>
    sendTo(account, messagePage(host, 1, thread, cursor, signal, pins))
  const recent = await page(null, null)
  expect(historyHead(host, 1, recent.items[0])).toBe(17)
  expect(historyHead('other.test', 1, recent.items[0])).toBeNull()
  expect(historyHead(host, 2, recent.items[0])).toBeNull()
  expect(historyHead(host, 1, msg(18))).toBeNull()
  const replies = await page(4, null)
  expect(historyHead(host, 1, replies.items[0], 4)).toBe(17)
  expect(historyHead(host, 1, recent.items[0], 4)).toBeNull()
  expect(historyHead(host, 1, replies.items[0])).toBeNull()
  expect(historyHead(host, 1, replies.items[0], 5)).toBeNull()
  expect(historyHead('holder.test', 1, replies.items[0], 4)).toBeNull()
  expect(historyHead(host, 1, (await page(null, '99')).items[0])).toBeNull()
  expect(historyHead(host, 1, (await page(null, null, true)).items[0])).toBeNull()
  expect(historyHead(host, 1, (await page(4, '99')).items[0], 4)).toBeNull()
  expect(calls).toHaveLength(5)
  account.lifetime.endSession()
  expect(historyHead(host, 1, replies.items[0], 4)).toBeNull()
  expect(historyHead(host, 1, recent.items[0])).toBeNull()
})

test('a thread activity shortcut verifies the exact root without marking the channel read', async () => {
  const account = testAccount('alice')
  const signal = account.lifetime.sessionMark()
  const calls: unknown[] = []
  let answer = [msg(4)]
  account.api.call = (async (_: unknown, args: unknown) => {
    calls.push(args)
    return answer
  }) as typeof account.api.call
  const open = () => sendTo(account, threadRoot(host, 1, 4, signal))
  expect(() => threadRoot('https://' + host, 1, 4, signal)).toThrow()
  expect(() => threadRoot(host, 1, -1, signal)).toThrow()
  expect(historyHead(host, 1, await open())).toBeNull()
  expect(calls).toEqual([{ path: { host, id: 1 }, query: { around: 4, limit: 1 }, signal }])
  for (const post of [msg(5), msg(4, { channel_id: 2 }), msg(4, { thread_root_id: 2 })]) {
    answer = [post]
    await expect(open()).rejects.toThrow('no longer available')
  }
  answer = [msg(5, { thread_root_id: 2 })]
  for (const root of [4, null])
    await expect(sendTo(account, messagePage(host, 1, root, null, signal))).rejects.toThrow(
      'different thread'
    )
})

test('a reused history response never makes a pin, older page or superseded view readable', async () => {
  const account = testAccount('alice')
  const post = msg(7)
  account.api.call = (async () => [post]) as typeof account.api.call
  const first = new AbortController()
  const recent = await sendTo(account, messagePage(host, 1, null, null, first.signal))
  const signal = account.lifetime.sessionMark()
  const pins = await sendTo(account, messagePage(host, 1, null, null, signal, true))
  const earlier = await sendTo(account, messagePage(host, 1, null, '8', signal))
  const replacement = await sendTo(account, messagePage(host, 1, null, null, signal))
  first.abort()
  for (const page of [recent, earlier, pins]) expect(historyHead(host, 1, page.items[0])).toBeNull()
  expect(historyHead(host, 1, replacement.items[0])).toBe(7)
})

test('read acknowledgement requires a visible foreground account and dies with the session', async () => {
  const account = testAccount('alice')
  const session = account.lifetime.sessionMark()
  const calls: unknown[] = []
  account.api.call = (async (_: unknown, args: unknown) => {
    calls.push(args)
    return { ok: true }
  }) as typeof account.api.call
  expect(await markRemoteRead(account, host, 1, 17, () => false)).toBe(false)
  account.mode = 'live'
  expect(await markRemoteRead(account, host, 1, 17, () => true)).toBe(false)
  expect(calls).toHaveLength(0)
  account.mode = 'shown'
  expect(await markRemoteRead(account, host, 1, 17, () => true)).toBe(true)
  expect(calls).toEqual([{ path: { host, id: 1 }, body: { through: 17 }, signal: session }])
  const pending = markRemoteRead(account, host, 1, 22, () => true)
  account.lifetime.endSession()
  expect(await pending).toBe(false)
})

test('reply reads carry their root, and failed or cancelled reads do not confirm a badge change', async () => {
  const account = testAccount('alice')
  const sent: unknown[] = []
  account.api.send = async (method, path, body) => {
    sent.push([method, path, body])
    return Response.json({ ok: sent.length !== 3 })
  }
  const visible = () => true
  for (const root of [0, -1, 18, 19, 3.5, NaN]) {
    expect(await markRemoteRead(account, host, 1, 18, visible, root)).toBe(false)
  }
  expect(await markRemoteRead(account, 'https://' + host, 1, 18, visible, 4)).toBe(false)
  expect(await markRemoteRead(account, host, 0, 18, visible, 4)).toBe(false)
  expect(await markRemoteRead(account, host, 1, 18, () => false, 4)).toBe(false)
  expect(sent).toHaveLength(0)
  expect(await markRemoteRead(account, host, 1, 18, visible, 4)).toBe(true)
  expect(await markRemoteRead(account, host, 1, 19, visible)).toBe(true)
  const path = '/remote/holder.test%3A8443/channels/1/read'
  expect(sent).toEqual([
    ['POST', path, { through: 18, thread: 4 }],
    ['POST', path, { through: 19 }],
  ])
  expect(await markRemoteRead(account, host, 1, 23, visible, 4)).toBe(false)
  const cancel = new AbortController()
  const pending = markRemoteRead(account, host, 1, 24, visible, 4, cancel.signal)
  cancel.abort()
  expect(await pending).toBe(false)
})
