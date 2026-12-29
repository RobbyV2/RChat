import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { MatchText, RemoteSearch } from '../../components/remote/search'
import { ops, sendTo } from '../asks'
import { AccountProvider } from '../client/react'
import {
  checkedMatches,
  discoveryInvite,
  matchContext,
  publicServers,
  remoteSearchPage,
} from '../remote/search'
import type { Message, SearchResult } from '../types'
import { media, msg, textChannel, user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const place = { host: 'away.example:8443', server: 'club@home' }
const channel = 7
const hit = (over: Partial<Message> = {}): SearchResult => ({
  server: place.server,
  channel_name: 'chat',
  message: msg(41, { channel_id: channel, ...over }),
})

function session() {
  const account = testAccount('alice', 'https://home.example')
  const state = account.store.getInitialState()
  Object.assign(state, {
    instance: { host: 'home.example', fed: { majors: [1], features: ['directory'] } },
    settings: {
      ...state.settings,
      fed: true,
      fed_servers_out: 'any',
      fed_directory: true,
      server_search: true,
    },
  })
  account.store.setState(state)
  return account
}

test('remote search sends the literal query and cursor only to the selected channel on one holder', async () => {
  const account = session()
  const signal = account.lifetime.sessionMark()
  const calls: unknown[] = []
  account.api.call = (async (_: unknown, args: unknown) => {
    calls.push(args)
    return { items: [], next: '3431' }
  }) as typeof account.api.call
  const q = 'needle &channel_id=88'
  const page = await sendTo(account, remoteSearchPage(place, channel, '  ' + q, '3432', signal))
  expect(page).toEqual({ items: [], next: '3431' })
  expect(calls).toEqual([
    { path: { host: place.host, id: channel }, query: { q, cursor: '3432' }, signal },
  ])
  for (const bad of [' ', 'a\0b'])
    expect(() => remoteSearchPage(place, channel, bad, null, signal)).toThrow()
  expect(() =>
    remoteSearchPage({ ...place, host: 'away.example/path' }, channel, q, null, signal)
  ).toThrow()
})

test('a remote search rejects an entire mixed page, including an unrelated server, a DM or a loop', () => {
  const check = (tail: SearchResult) =>
    checkedMatches(place, channel, { items: [hit(), tail], next: null }, null)
  expect(check(hit({ id: 40, thread_root_id: 3 })).items).toHaveLength(2)
  for (const invalid of [
    { ...hit(), server: 'other' },
    hit({ channel_id: 8 }),
    hit({ dm_id: 1 }),
    hit({ thread_root_id: 41 }),
    hit({ id: -1 }),
    hit({ kind: 'join' }),
  ])
    expect(() => check(invalid)).toThrow()
  expect(() => checkedMatches(place, channel, { items: [], next: 'abc' }, 'abc')).toThrow()
  expect(() =>
    checkedMatches(place, channel, { items: Array(26).fill(hit()), next: null }, null)
  ).toThrow()
})

test('thread context opens its visible root first and never trusts an attachment from the search hit', async () => {
  const account = session()
  const signal = account.lifetime.sessionMark()
  const match = hit({ thread_root_id: 12, media: media() })
  const root = msg(12, { channel_id: channel })
  const reply = hit({ thread_root_id: 12 }).message
  const calls: string[] = []
  answerOp(account.api, ops.remote_messages, ({ path, query }) => {
    calls.push(path.host + '/' + path.id + '/' + query?.around)
    return [root]
  })
  answerOp(account.api, ops.remote_thread, ({ path, query }) => {
    calls.push(path.host + '/' + path.id + '/' + query?.around)
    return [reply]
  })
  const run = () => sendTo(account, matchContext(account, place, channel, match, signal))
  expect((await run()).items).toEqual([root, reply])
  expect(calls).toEqual([place.host + '/7/12', place.host + '/12/41'])
  answerOp(account.api, ops.remote_messages, () => [msg(12, { channel_id: 8 })])
  await expect(run()).rejects.toThrow('no longer available')
  for (const unavailable of [
    msg(12, { channel_id: channel, unreadable: true }),
    msg(12, { channel_id: channel, kind: 'join' }),
  ]) {
    answerOp(account.api, ops.remote_messages, () => [unavailable])
    await expect(run()).rejects.toThrow('no longer available')
  }
  expect(calls).toHaveLength(2)
  answerOp(account.api, ops.remote_messages, () => {
    account.lifetime.endSession()
    return [root]
  })
  await expect(run()).rejects.toThrow()
  expect(calls).toHaveLength(2)
})

test('a directory lookup uses its own budgeted endpoint and the chosen holder, including its port', async () => {
  const account = session()
  const signal = account.lifetime.sessionMark()
  answerOp(account.api, ops.fed_directory, ({ path, query }) => {
    expect(path.host).toBe(place.host)
    expect(query).toEqual({ q: 'Club', cursor: null })
    return {
      servers: [
        { server: place.server, name: 'Club', icon: false, description: '', members: 3, online: 2 },
      ],
      next: 'next',
    }
  })
  const result = await sendTo(account, publicServers(account, place.host, ' Club ', null, signal))
  expect(result.items[0].invite).toMatchObject({
    server: place.server,
    origin: 'https://' + place.host,
    password: null,
  })
  expect(result.next).toBe('next')
  expect(() => discoveryInvite(place.host, '../other')).toThrow()
  expect(() => publicServers(account, 'home.example', '', null, signal)).toThrow()
  expect(() => publicServers(account, place.host, 'x'.repeat(101), null, signal)).toThrow()
  account.store.setState(s => ({ settings: { ...s.settings, fed_directory: false } }))
  expect(() => publicServers(account, place.host, '', null, signal)).toThrow()
})

test('long remote handles can wrap beside a timestamp and empty previews leave no blank row', () => {
  const account = session()
  const handle = 'reader'.repeat(20)
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <MatchText host={place.host} message={hit({ author: user(handle), content: '  ' }).message} />
    </AccountProvider>
  )
  expect(html).toContain(`${handle}@${place.host}`)
  expect(html).toMatch(/flex-wrap[^>]*items-baseline[^>]*><strong[^>]*wrap-anywhere/)
  expect(html).toMatch(/<time[^>]*max-w-full[^>]*tabular-nums/)
  expect(html).not.toContain('<p')
})

test('remote search controls respect the channel switch and the directory capability', () => {
  const account = session()
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <RemoteSearch
          place={place}
          channel={{ ...textChannel(channel), features: [{ key: 'message_search', on: false }] }}
        />
        <MatchText host={place.host} message={hit({ media: media() }).message} />
        <MatchText host={place.host} message={hit({ author: user('bob@other.example') }).message} />
      </AccountProvider>
    )
  const html = render()
  expect(html).toContain('Message search is off in this channel.')
  expect(html).toContain('Find public servers')
  expect(html).toContain('alice@away.example:8443')
  expect(html).toContain('bob@other.example')
  expect(html).not.toContain('bob@other.example@')
  expect(html).not.toContain('f.png')
  account.store.getInitialState().settings.fed_directory = false
  expect(render()).not.toContain('Find public servers')
})
