import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { BlockedList } from '../../components/blocking'
import { MessagePane } from '../../components/message_pane'
import { P2pChatBody } from '../../components/p2p/p2p_chat'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import { markSeen, noticeGaps, onlyYouEmpty, takeNotices } from '../only_you'
import type { P2pChat } from '../p2p/app'
import { me, msg, serverDetail, summary, textChannel, user } from './fixtures'
import { seedPeer } from './helpers/peer_place'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const at = (day: number) => new Date(2026, 10, day, 12).getTime() / 1000
const order = (html: string) => html.match(/First post|Second post|Private reply|Later post/g)

test('the hosted timeline leaves a private reply at its time and breaks the public group until dismissed', () => {
  const account = testAccount('reader')
  const { store } = account
  const first = at(23)
  const messages = [
    msg(1, { content: 'First post', created_at: first }),
    msg(2, { content: 'Second post', created_at: first }),
    msg(3, { content: 'Later post', created_at: first + 1 }),
  ]
  const onlyYou = takeNotices(onlyYouEmpty(), [
    {
      id: 2,
      channel_id: 1,
      server: 'club',
      text: 'Private reply',
      kind: 'reminder',
      created_at: first,
      seen: false,
      spans: null,
      jump: null,
    },
  ])
  store.setState({
    me: me('reader', { servers: [summary('club')] }),
    view: { kind: 'channel', server: 'club', channelId: 1 },
    servers: { club: serverDetail('club', { channels: [textChannel(1)] }) },
    messages: { c1: messages.slice(0, 2) },
    onlyYou,
  })
  const draw = () => {
    Object.assign(store.getInitialState(), store.getState())
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <MessagePane onMenu={() => {}} onMembers={() => {}} />
      </AccountProvider>
    )
  }
  expect(order(draw())).toEqual(['First post', 'Second post', 'Private reply'])
  store.setState({ messages: { c1: messages } })
  const html = draw()
  expect(order(html)).toEqual(['First post', 'Second post', 'Private reply', 'Later post'])
  expect(html.match(/data-mid="\d+"/g)).toEqual(['data-mid="1"', 'data-mid="2"', 'data-mid="3"'])
  expect(html.match(/data-grouped=/g)).toHaveLength(1)
  expect(html).toContain('>Reminder<')
  expect(html).toContain('data-only-you')
  expect(html).toContain('>Dismiss<')
  store.setState({ onlyYou: markSeen(onlyYou, [2]) })
  const dismissed = draw()
  expect(dismissed).not.toContain('Private reply')
  expect(dismissed.match(/data-grouped=/g)).toHaveLength(2)
  store.setState({ messages: { c1: [] }, onlyYou })
  const alone = draw()
  expect(alone).toContain('Private reply')
  expect(alone).not.toContain('No messages here yet')
})

test('folded public messages keep the unread marker while private replies set their own date and the outbox date', () => {
  const account = testAccount('reader')
  account.store.getInitialState().blocked = { bob: true }
  const messages = [23, 25].map((day, i) =>
    msg(i + 1, { created_at: at(day), author: user('bob') })
  )
  const replies = noticeGaps(
    messages,
    m => m.created_at,
    [{ key: 1, ts: at(24), body: 'Private reply' }],
    false,
    false
  )
  const draw = (focusId: number | null) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <BlockedList
          messages={messages}
          replies={replies}
          focusId={focusId}
          dividerAt={1}
          divider={<span data-divider />}
          row={(_, i) => <span data-public={i} />}
          tail={last => <span data-last={last} />}
        />
      </AccountProvider>
    )
  const folded = draw(null)
  expect(folded).toContain('2 blocked messages')
  expect(folded).toContain('data-divider')
  expect(folded).not.toContain('data-public')
  expect(folded).toContain('data-date-divider="2026-11-24"')
  expect(folded).not.toContain('data-date-divider="2026-11-25"')
  expect(folded).toContain('Private reply')
  expect(folded).toContain(`data-last="${at(24)}"`)
  const opened = draw(2)
  expect(opened.match(/data-public="[01]"|Private reply/g)).toEqual([
    'data-public="0"',
    'Private reply',
    'data-public="1"',
  ])
  expect(opened).toContain('data-date-divider="2026-11-25"')
  expect(opened).toContain(`data-last="${at(25)}"`)
})

test('P2P warnings follow equal-time posts, keep millisecond order and only appear in their own channel', () => {
  const account = testAccount('reader')
  const app = createPeerFixture(account, 'reader')
  const room = 'R'.repeat(43)
  const ch = 'garden'
  const first = at(23) * 1000 + 200
  const chat: P2pChat = {
    room,
    ch,
    peer: '',
    more: false,
    loading: false,
    readSeq: 0,
    missed: [],
    messages: ['First post', 'Second post', 'Later post'].map((body, i) => ({
      id: `event${i}`,
      ts: i === 2 ? first + 1 : first,
      sentTs: first,
      sender: 'bob',
      sortKey: String(i),
      seq: i + 1,
      body,
      reply: null,
      mentions: [],
      fwd: null,
      att: [],
      edited: null,
      reactions: [],
      pinned: null,
      late: false,
      pending: false,
      failed: false,
      call: null,
    })),
  }
  seedPeer(app, {
    me: 'me',
    server: { room, ch },
    chat,
    servers: {
      [room]: peerServerView(room, 'me', { channels: [peerChannelView(ch, 'Garden', 'text')] }),
    },
    onlyYou: {
      [room]: [
        {
          id: 'note',
          channel: ch,
          kind: 'warning',
          text: 'Private reply',
          at: first,
          from: 'Care team',
        },
        { id: 'other', channel: 'other', text: 'Another channel', at: first, from: 'Bot' },
      ],
    },
  })
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <P2pProvider identity={app}>
        <P2pChatBody
          chat={chat}
          header={null}
          peerFull={false}
          gap={false}
          online={false}
          gapOffline={null}
          empty={{ title: null, line: null }}
          dataAttr={{}}
        />
      </P2pProvider>
    </AccountProvider>
  )
  expect(order(html)).toEqual(['First post', 'Second post', 'Private reply', 'Later post'])
  expect(html).toContain('Care team')
  expect(html).not.toContain('Another channel')
  expect(html).toContain('lucide-triangle-alert')
  expect(html.match(/data-mid=/g)).toHaveLength(3)
  expect(html.match(/data-grouped=/g)).toHaveLength(1)
  expect(html.match(/data-date-divider=/g)).toHaveLength(1)
})
