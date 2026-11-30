import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { MarkdownMessage } from '../../components/markdown_message'
import { AccountProvider } from '../client/react'
import type { PlaceAddress, PlaceLocation } from '../api/gen'
import { placeLookups, PlaceLookups } from '../place_locations'
import { membersOf } from '../forward_locate'
import { placeLinkPath, type PlaceTarget } from '../message_links'
import { hostedPlaceLabel, peerPlaceLabel } from '../place_link_pill'
import { initialPeerState } from '../p2p/app/store'
import type { ServerView } from '../p2p/server/types'
import type { HeldOriginal } from '../forward_pill'
import { msg, user } from './fixtures'
import { testAccount } from './test_account'

const place = { kind: 'channel', server: 'club', channelId: 7 } as const
const message = { kind: 'message', place, thread: null, id: 23 } as const
const secret = { kind: 'channel', server: 'private-slug', channelId: 91 } as const
const found: PlaceLocation = {
  room: {
    kind: 'channel',
    server: { name: 'club', display_name: 'Book Club', icon_kind: 'letter', icon_image: null },
    channel_id: 7,
    channel_name: 'reading',
    sensitive: false,
  },
  message: {
    id: 23,
    author: user('lee'),
    created_at: 50,
    content: 'Read on Sunday',
    server: 'club',
    channel_id: 7,
    dm_id: null,
    thread_root_id: null,
    forwarded: false,
    forward: null,
    has_media: false,
    kind: 'user',
  },
}

test('ten inline occurrences use the gated answer, keep the snippet and hide unreadable names', async () => {
  const owner = testAccount('jo', 'https://pill.example')
  const state = owner.store.getState()
  const access = JSON.stringify([
    state.me?.username,
    membersOf(state),
    state.guestServers,
    state.channelLabelEpoch,
  ])
  const input = [message, secret, place].map(target => ({ target, consent: false }))
  const link = (target: PlaceTarget) => owner.conn.origin + placeLinkPath(target)
  const words = [link(message), link(secret), ...Array<string>(9).fill(link(place))].join(' ')
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={owner}>
        <MarkdownMessage message={msg(9, { content: words })} />
      </AccountProvider>
    )
  const pending = render()
  expect(pending.match(/data-place-link="pending"/g)?.length).toBe(10)
  expect(pending).not.toContain('private-slug')
  expect(pending).not.toContain('Read on Sunday')
  await placeLookups(owner).load(input, access, async () => [
    found,
    null,
    { room: found.room, message: null },
  ])
  const html = render()
  expect(html).toContain('data-place-link="closed"')
  expect(html).toContain('No access')
  expect(html).not.toContain('private-slug')
  expect(html).toContain('Message in #reading, Book Club')
  expect(html).toContain('Read on Sunday')
  expect(html).toContain('data-link-card="23"')
  expect(html.match(/data-place-link=/g)?.length).toBe(10)
  expect(html).toContain('>' + link(place) + '</')
  expect(
    placeLookups(testAccount('lee', owner.conn.origin)).get(placeLinkPath(message), false, access)
  ).toBeUndefined()
})

test('concurrent rows share each pending lookup and rejected access cannot be resurrected by a late answer', async () => {
  const cache = new PlaceLookups()
  const input = [
    { target: message, consent: false },
    { target: secret, consent: false },
  ]
  let calls = 0
  let answer: (v: (PlaceLocation | null)[]) => void = () => {}
  const request = (body: PlaceAddress[]) => {
    calls++
    expect(body).toHaveLength(2)
    return new Promise<(PlaceLocation | null)[]>(resolve => {
      answer = resolve
    })
  }
  const first = cache.load(input, 'jo', request)
  await cache.load(input, 'jo', request)
  expect(calls).toBe(1)
  cache.forget({ type: 'channel_perms_changed', server: 'club', channel_id: 7 })
  await cache.load([input[0]], 'jo', async () => [null])
  answer([found, null])
  await first
  expect(cache.get(placeLinkPath(message), false, 'jo')).toBeNull()
  expect(cache.get(placeLinkPath(message), true, 'jo')).toBeUndefined()
  expect(cache.get(placeLinkPath(secret), false, 'someone else')).toBeUndefined()
})

test('a viewing peer must hold the named event in its own joined room and visible channel', () => {
  const state = initialPeerState()
  const server = {
    id: 'r',
    name: 'Workshop',
    me: 'join',
    about: {},
    channels: [{ id: 'ch', name: 'drafts', sensitive: true }],
  } as ServerView
  state.servers = { r: server }
  const link = { kind: 'peer' as const, room: 'r', ch: 'ch', event: 'm' }
  const held: HeldOriginal = { room: 'r', ch: 'ch', ts: [3000], sender: 'u', texts: [], atts: [] }
  expect(peerPlaceLabel(state, link, undefined)).toBeUndefined()
  expect(peerPlaceLabel(state, link, null)).toBeNull()
  expect(peerPlaceLabel(state, link, { ...held, room: 'other' })).toBeNull()
  expect(peerPlaceLabel(state, link, { ...held, ch: 'secret' })).toBeNull()
  const thread = { ...link, thread: true } as const
  const root = { ...held, threadTitle: 'Retreat' }
  expect(peerPlaceLabel(state, thread, held, true)).toBeNull()
  expect(peerPlaceLabel(state, thread, root)?.thread).toBeUndefined()
  expect(peerPlaceLabel(state, thread, root, true)?.thread).toBe('Retreat')
  expect(peerPlaceLabel(state, link, held)).toMatchObject({
    names: { server: { name: 'Workshop' }, channel: { name: 'drafts' } },
    sensitive: true,
    sent: 3,
  })
  expect(peerPlaceLabel({ ...state, servers: {} }, link, held)).toBeNull()
  expect(
    peerPlaceLabel({ ...state, servers: { r: { ...server, me: 'leave' } } }, link, held)
  ).toBeNull()
})

test('sign-in redirects carry a peer address only in the fragment', async () => {
  const { loginHref } = await import('../../login/account_login')
  const room = 'A'.repeat(43),
    event = 'B'.repeat(42) + 'A'
  for (const href of [
    `/p/${room}/private-channel/${event}/`,
    `/p/#/${room}/private-channel/${event}/`,
  ]) {
    const url = new URL(
      loginHref(href, { username: 'sam', host: 'chat.test' }),
      'https://chat.test'
    )
    expect(url.searchParams.get('next')).toBe('/@sam@chat.test/p/')
    expect(url.pathname + url.search).not.toContain(room)
    expect(url.pathname + url.search).not.toContain('private-channel')
    expect(url.hash).toBe(`#/${room}/private-channel/${event}/`)
  }
})

test('a thread rooted at a forward does not use the quoted text as its name', () => {
  const copy = {
    ...found,
    message: { ...found.message!, forwarded: true, content: 'Private quote' },
  }
  expect(hostedPlaceLabel({ kind: 'thread', place, root: 23 }, copy).thread).toBe(
    'Forwarded message'
  )
  const dm = { kind: 'dm', dmId: 9 } as const
  const location = { ...found, room: { kind: 'dm', dm_id: 9, username: 'lee' } as const }
  expect(hostedPlaceLabel({ kind: 'thread', place: dm, root: 23 }, location)).toMatchObject({
    dm: 'lee',
    thread: 'Read on Sunday',
  })
})
