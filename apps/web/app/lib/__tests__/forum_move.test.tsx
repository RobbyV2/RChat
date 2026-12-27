import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ForwardCard } from '../../components/forwards'
import { HostedMove } from '../../components/forum/hosted_move'
import type { Channel, PostSummary } from '../api/gen'
import { AccountProvider } from '../client/react'
import { me, msg, serverDetail, summary, textChannel, user } from './fixtures'
import { answerPrompt } from './helpers/viewing'
import { testAccount } from './test_account'
import { channelTarget } from '../viewing'

const post: PostSummary = {
  id: 5,
  channel_id: 1,
  title: 'Opening hours',
  author: 'alice',
  type: 'discussion',
  created_at: 100,
  last_activity_at: 200,
  reply_count: 1,
  ups: 0,
  downs: 0,
  score: 0,
  tags: [],
  closed: false,
  locked: false,
  archived: false,
  pinned: null,
  faq: null,
  solved: false,
  answer_id: null,
  wiki: false,
  op_deleted: false,
}

function show({
  moderator = false,
  crossServer = false,
  preview = false,
  guest = false,
  source = {},
  target = {},
  expired = false,
  sealed = false,
}: {
  moderator?: boolean
  crossServer?: boolean
  preview?: boolean
  guest?: boolean
  source?: Partial<Channel>
  target?: Partial<Channel>
  expired?: boolean
  sealed?: boolean
} = {}) {
  const account = testAccount('reader')
  const a: Channel = { ...textChannel(1), kind: 'forum', ...source }
  const b: Channel = { ...textChannel(2), kind: 'forum', ...target }
  if (a.sensitive) {
    const viewing = account.viewing
    void viewing.requestViewing(channelTarget('reader', 'instance', 'home', a, viewing.connection))
    answerPrompt(viewing, true)
  }
  account.store.setState({
    me: me('reader', { servers: preview ? [summary('home')] : [summary('home'), summary('away')] }),
    guest,
    view: { kind: 'channel', server: 'home', channelId: 1 },
    panel: {
      kind: 'thread',
      root: msg(5, { channel_id: 1, expires_at: expired ? 4_000_000_000 : null }),
    },
    servers: {
      home: serverDetail('home', {
        channels: crossServer ? [a] : [a, b],
        seal: { own: sealed, on: sealed, forced: false, server_forced: false },
      }),
      away: serverDetail('away', { channels: crossServer ? [b] : [] }),
    },
  })
  Object.assign(account.store.getInitialState(), account.store.getState())
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <HostedMove post={post} moderator={moderator} busy={false} />
    </AccountProvider>
  )
}

test('a member can share to a joined forum, and only a moderator can move within the server', () => {
  expect(show()).toContain('Share to forum')
  expect(show()).not.toContain('Move post')
  expect(show({ moderator: true })).toContain('Move post')
  const away = show({ moderator: true, crossServer: true })
  expect(away).toContain('Share to forum')
  expect(away).not.toContain('Move post')
  expect(show({ crossServer: true, preview: true })).toBe('')
  expect(show({ guest: true, moderator: true })).toBe('')
})

test('the forward shows its saved post title only with the permitted message body', () => {
  const account = testAccount('reader')
  account.store.setState({
    servers: {
      home: serverDetail('home', {
        channels: [textChannel(1), { ...textChannel(7), kind: 'forum' }],
      }),
    },
  })
  Object.assign(account.store.getInitialState(), account.store.getState())
  const copy = msg(6, {
    content: 'At noon',
    forward: {
      author: user('alice'),
      source_id: 5,
      created_at: 100,
      post_title: 'Original hours',
      origin: '#c7 - home',
      origin_channel: 'c7',
      origin_channel_id: 7,
      origin_server: 'home',
      origin_server_channel: null,
      dropped: null,
    },
  })
  const display = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <ForwardCard m={copy} canDelete={false} />
      </AccountProvider>
    )
  expect(display()).toContain('Original hours')
  account.store.setState({ blocked: { alice: true } })
  Object.assign(account.store.getInitialState(), account.store.getState())
  expect(display()).not.toContain('Original hours')
})

test('sharing honors forwarding at both ends and excludes other channel kinds and unsafe destinations', () => {
  const off = { features: [{ key: 'forwarding', on: false }] }
  expect(show({ source: off })).toBe('')
  expect(show({ target: off })).toBe('')
  expect(show({ target: off, moderator: true })).toContain('Move post')
  expect(show({ target: { kind: 'text' }, moderator: true })).toBe('')
  expect(show({ target: { member_posts: false } })).toBe('')
  expect(show({ expired: true, moderator: true })).toBe('')
  expect(show({ sealed: true, moderator: true })).toBe('')
  expect(show({ source: { sensitive: true }, moderator: true })).toBe('')
  expect(show({ source: { sensitive: true }, target: { sensitive: true } })).toContain(
    'Share to forum'
  )
})
