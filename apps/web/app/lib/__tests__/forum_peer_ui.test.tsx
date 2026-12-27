import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ForumSettings } from '../../components/forum/settings'
import { PostActions, ThreadActions } from '../../components/forum/post_actions'
import type { Forum } from '../../components/forum/compose'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { defaultForum } from '../forum/rules'
import { b64u } from '../p2p/canonical'
import type { P2pMessage } from '../p2p/dm'
import { createPeerFixture, peerServerView } from './peer_fixture'
import { testAccount } from './test_account'

const roleId = b64u(new Uint8Array(32).fill(21))
const forum: Forum = {
  room: 'room',
  ch: 'help',
  manage: true,
  options: { ...defaultForum, posting: 'roles', post_roles: [roleId] },
  actor: { id: 'moderator', moderator: true, send: true, roles: [] },
}

test('the P2P forum role picker shows selected creation-event IDs', () => {
  const account = testAccount('admin')
  const app = createPeerFixture(account, 'admin')
  const room = peerServerView('room', 'admin', {
    roles: [
      {
        id: roleId,
        name: 'Writers',
        color: null,
        pos: 1,
        icon: null,
        hoist: false,
        tint: false,
        dpos: null,
        bits: 0,
        holders: 1,
        below: true,
        held: false,
      },
    ],
  })
  app.useP2p.setState({ servers: { room } })
  Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <P2pProvider identity={app}>
        <ForumSettings forum={forum} close={() => {}} />
      </P2pProvider>
    </AccountProvider>
  )
  expect(html).toContain('Writers')
  expect(html).not.toContain('Create a role first')
})

test('peer readers can jump to the accepted answer and only an author or moderator can change it', () => {
  const account = testAccount('reader')
  const app = createPeerFixture(account, 'reader')
  const root = {
    id: 'question',
    sender: 'author',
    forum: {
      post: {
        state: {
          title: 'Coffee?',
          author: 'author',
          ptype: 'question',
          answer: 'first',
          pin: null,
        },
      },
    },
  } as unknown as P2pMessage
  const render = (id: string, actor: Forum['actor']) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <ThreadActions message={{ ...root, id }} root={root} forum={{ ...forum, actor }} />
        </P2pProvider>
      </AccountProvider>
    )
  const reader = { ...forum.actor, id: 'reader', moderator: false }
  expect(render('question', reader)).toContain('View accepted answer')
  expect(render('first', reader)).toContain('Accepted answer')
  expect(render('first', reader)).not.toContain('Clear answer')
  expect(render('second', reader)).not.toContain('Replace accepted answer')
  for (const actor of [forum.actor, { ...reader, id: 'author' }]) {
    expect(render('first', actor)).toContain('Clear answer')
    expect(render('second', actor)).toContain('Replace accepted answer')
  }
})

test('peer post options honor type needs and reserve FAQ and pin positions for moderators', () => {
  const account = testAccount('reader')
  const app = createPeerFixture(account, 'reader')
  const message = {
    id: 'question',
    sender: 'author',
    forum: {
      post: {
        state: {
          title: 'Help',
          author: 'author',
          ptype: 'question',
          tags: [],
          closed: null,
          locked: false,
          archived: false,
          wiki: false,
          answer: null,
          slow: 0,
          pin: 1,
          faq: 3,
        },
        has: { text: true, poll: false, attachment: false, link: false, media: false },
      },
    },
  } as unknown as P2pMessage
  const render = (moderator: boolean) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <PostActions
            forum={{
              ...forum,
              actor: { ...forum.actor, id: 'author', moderator },
              options: {
                ...forum.options,
                types: ['discussion', 'question', 'announcement', 'media'],
              },
            }}
            message={message}
            onClose={() => {}}
          />
        </P2pProvider>
      </AccountProvider>
    )
  expect(render(false)).toContain('Change type to discussion')
  expect(render(false)).not.toContain('Change type to announcement')
  expect(render(false)).not.toContain('Set FAQ position')
  expect(render(true)).toContain('Change type to announcement')
  expect(render(true)).not.toContain('Change type to media')
  expect(render(true)).toContain('Set FAQ position')
  expect(render(true)).toContain('Set pin position')
})
