import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Following, FollowingPage } from '../../components/profile_posts/following'
import { IdentityPicker, Scope, openAs } from '../../components/profile_posts/identities'
import { client } from '../client/client'
import { P2pProvider, useP2pApp } from '../client/p2p_react'
import { AccountProvider, useAccount } from '../client/react'
import { removeP2pDb } from '../p2p/db'
import { PeerProfilePosts } from '../p2p/profile_posts/adapter'
import { cell, constant } from '../place/live'
import { readFeed, type FeedPage } from '../profile_posts/feed'
import type { Post } from '../profile_posts/model'
import { feedReaders, type FeedReader } from '../profile_posts/readers'
import type { FeedPermissions } from '../profile_posts/timeline'
import { user } from './fixtures'
import { own } from './helpers/fixture'
import { seedPeer } from './helpers/peer_place'
import { Hub, makeNode } from './p2p_net'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const policy: FeedPermissions = {
  profile_posts: true,
  social_feed: true,
  post_follows: true,
  chronological: true,
  public_posts: false,
  guest_posts: false,
  social_ranking: false,
  recommendations: false,
  post_media: false,
  post_video: false,
  post_audio: false,
  post_favorites: false,
  post_notices: false,
  post_bookmarks: false,
  post_search: false,
  activitypub: false,
  activitypub_receive: false,
}

function pair() {
  const a = testAccount('alex', 'https://one.test')
  const b = testAccount('alex', 'https://two.test')
  return feedReaders([a, b], () => constant(policy)).get()
}

const picker = (readers: FeedReader[], keys: string[], multiple: boolean) =>
  renderToStaticMarkup(
    <IdentityPicker
      readers={readers}
      keys={keys}
      initial={readers[0].key}
      multiple={multiple}
      label={multiple ? 'Show updates for' : 'Publish as'}
      change={() => {}}
    />
  )

test('the combined picker has named toggles and one keyboard entry, with no implicit writer', () => {
  const readers = pair()
  const keys = readers.map(r => r.key)
  const combined = picker(readers, keys, true)
  expect(combined).toContain('role="toolbar"')
  expect(combined).toContain('aria-label="Show updates for"')
  expect(combined).toContain('All identities')
  expect(combined).toContain('Current only')
  expect(combined.match(/aria-pressed="true"/g)).toHaveLength(2)
  expect(combined.match(/tabindex="0"/gi)).toHaveLength(1)
  expect(combined.match(/tabindex="-1"/gi)).toHaveLength(1)
  for (const host of ['one.test', 'two.test']) expect(combined).toContain('@alex@' + host)

  const unchosen = picker(readers, keys, false)
  expect(unchosen).toContain('role="radiogroup"')
  expect(unchosen).toContain('aria-label="Publish as"')
  expect(unchosen).not.toContain('All identities')
  expect(unchosen).not.toContain('Current only')
  expect(unchosen).not.toContain('aria-checked="true"')
  const single = picker(readers, [keys[1]], false)
  expect(single.match(/role="radio"/g)).toHaveLength(2)
  expect(single.match(/aria-checked="true"/g)).toHaveLength(1)
  expect(single.match(/tabindex="0"/gi)).toHaveLength(1)
  expect(single).not.toContain('aria-pressed')
})

test('a held picker and an old scope cannot expose a replaced or hidden session', () => {
  const readers = pair()
  const [first, second] = readers
  first.account.lifetime.endSession()
  expect(picker(readers, [first.key], false)).not.toContain('aria-checked="true"')
  expect(picker(readers, [first.key], true)).not.toContain('one.test')
  expect(renderToStaticMarkup(<Scope reader={first}>hidden</Scope>)).toBe('')
  second.account.store.setState({ streamer: true })
  expect(picker(readers, [second.key], true)).toBe('')
})

test('a hosted reader clears the surrounding peer and uses its own account', () => {
  const [first, second] = pair()
  const app = createPeerFixture(first.account, 'alex')
  function Context() {
    const account = useAccount()
    const peer = useP2pApp()
    return <span>{account.conn.host + (peer ? ' peer' : ' hosted')}</span>
  }
  const html = renderToStaticMarkup(
    <AccountProvider session={first.account}>
      <P2pProvider identity={app}>
        <Context />
        <Scope reader={second}>
          <Context />
        </Scope>
      </P2pProvider>
    </AccountProvider>
  )
  expect(html).toContain('one.test peer')
  expect(html).toContain('two.test hosted')
})

test('a peer is identified separately from its host and disappears when its key changes', async () => {
  const account = testAccount('alex')
  const app = createPeerFixture(account, 'alex')
  const local = await makeNode(new Hub(), 'Travel')
  const peer = own(new PeerProfilePosts(local), async posts => {
    posts.stop()
    local.node.stop()
    local.store.close()
    await removeP2pDb(local.db)
  })
  app.p2p.profilePosts = () => peer
  const me = local.node.ik
  seedPeer(app, { account: 'alex', enabled: true, name: 'Travel', me })
  const readers = feedReaders([account], () => constant(policy)).get()
  const keys = readers.map(reader => reader.key)
  const html = picker(readers, keys, true)
  expect(html).toContain('Travel')
  expect(html).toContain(me.slice(0, 8))
  expect(html).not.toContain(me)
  expect(html.match(/@alex@instance\.test/g)).toHaveLength(2)
  const panel = renderToStaticMarkup(
    <Following readers={readers} close={() => {}} people={() => {}} />
  )
  expect(panel).toContain('while contacts are connected')
  app.useP2p.setState({ me: null })
  expect(picker(readers, keys, true)).not.toContain('Travel')
  expect(picker(readers, keys, false)).not.toContain('aria-checked="true"')
})

test('profile navigation never falls back to the foreground or opens a revoked author', () => {
  const [first, second] = pair()
  own(client.shown(), previous => client.show(previous, 'none'))
  client.show(first.account, 'none')
  const opened: string[] = []
  for (const { account } of [first, second])
    account.store.setState({ openProfile: () => opened.push(account.conn.host) })
  const anchor = { getBoundingClientRect: () => ({ right: 15, top: 30 }) } as HTMLElement
  const person = { author: 'jo', user: user('jo') }
  let closed = 0
  const open = openAs(second, () => closed++)
  open({ author: 'jo', user: user('different') }, anchor)
  expect(client.shown()).toBe(first.account)
  open(person, anchor)
  expect(opened).toEqual(['two.test'])
  expect(closed).toBe(1)
  client.show(first.account, 'none')
  second.account.store.setState({ blocked: { jo: true } })
  open(person, anchor)
  second.account.store.setState({ blocked: {} })
  second.account.lifetime.endSession()
  open(person, anchor)
  expect(client.shown()).toBe(first.account)
  expect(opened).toEqual(['two.test'])
  expect(closed).toBe(1)
})

const post = (body: string, created: number): Post => ({
  id: '3',
  author: 'jo',
  user: user('jo'),
  audience: 'profile',
  created,
  edited: null,
  body,
})

const show = (readers: FeedReader[], page: FeedPage, older = false) =>
  renderToStaticMarkup(
    <FollowingPage
      readers={readers}
      page={page}
      older={older}
      close={() => {}}
      refresh={() => {}}
      people={() => {}}
    />
  )

test('same author and post ID from two services stay chronological and carry the right reader', async () => {
  const readers = pair()
  const [a, b] = readers
  a.source.load = async () => ({
    items: [{ ...post('First site', 1000), edited: 9000 }],
    next: null,
  })
  b.source.load = async () => ({ items: [post('Second site', 2000)], next: null })
  const page = await readFeed(readers, null, new AbortController().signal)
  const html = show(readers, page)
  expect(html.match(/<article\b/g)).toHaveLength(2)
  const labels = [...html.matchAll(/role="group" aria-labelledby="([^"]+)"/g)].map(m => m[1])
  expect(new Set(labels).size).toBe(2)
  for (const id of labels) expect(html).toContain(`id="${id}"`)
  const rows = html.split('Seen as ').slice(1)
  expect(rows).toHaveLength(2)
  expect(rows[0]).toContain('@alex@two.test')
  expect(rows[0]).toContain('@jo@two.test')
  expect(rows[0]).toContain('Second site')
  expect(rows[1]).toContain('@alex@one.test')
  expect(rows[1]).toContain('@jo@one.test')
  expect(rows[1]).toContain('First site')
  expect(show([a], page)).not.toContain('Second site')
  expect(show([a], page)).not.toContain('Seen as')
  b.account.store.setState({ blocked: { jo: true } })
  expect(show(readers, page)).not.toContain('Second site')
  a.account.lifetime.endSession()
  expect(show(readers, page)).not.toContain('<article')
})

test('a refused source is identified once, and empty pages and revoked policy are distinct', () => {
  const [a, b] = pair()
  const empty = { items: [], failed: [], next: null }
  const partial = show([a, b], {
    ...empty,
    failed: [b],
    items: [{ reader: a, post: post('OK', 1) }],
  })
  expect(partial).toContain('@alex@two.test')
  expect(partial).toContain('Retry')
  expect(partial).toContain('OK')
  expect(partial).not.toContain('No posts yet')
  expect(partial).not.toContain('Find people')
  const first = show([a], empty)
  expect(first).toMatch(/data-empty-state=""[^>]*\bp-0\b/)
  expect(first).toMatch(/role="status".*No posts yet.*<\/div><button.*Find people/)
  expect(show([a], empty, true)).toContain('No visible posts on this page')
  expect(show([a], empty, true)).not.toContain('Find people')
  const access = cell<FeedPermissions | null>(policy)
  const readers = feedReaders([a.account], () => access).get()
  const page = { ...empty, items: [{ reader: readers[0], post: post('Hidden on revocation', 1) }] }
  expect(show(readers, page)).toContain('Hidden on revocation')
  access.set(() => null)
  expect(show(readers, page)).not.toContain('Hidden on revocation')
  const denied = feedReaders([a.account], () => constant({ ...policy, post_follows: false })).get()
  expect(picker(denied, [denied[0].key], true)).toBe('')
  const html = renderToStaticMarkup(
    <Following readers={denied} close={() => {}} people={() => {}} />
  )
  expect(html).not.toContain('Manage following')
})

test('long qualified names can reflow, controls stay touch sized and the pane owns scrolling', () => {
  const name = 'ê'.repeat(90)
  const account = testAccount(name, 'https://long-instance-name.example.test')
  const readers = feedReaders([account], () => constant(policy)).get()
  const html =
    picker(readers, [readers[0].key], true) +
    renderToStaticMarkup(<Following readers={readers} close={() => {}} people={() => {}} />)
  expect(html).toContain('@' + name + '@long-instance-name.example.test')
  expect(html).toContain('Newest first')
  expect(html).toContain('Manage following')
  expect(html).toContain('Refresh')
  expect(html).toContain('min-w-0')
  expect(html).toContain('flex-wrap')
  expect(html).toContain('wrap-anywhere')
  expect(html).not.toMatch(/overflow-(?:[xy]-)?(?:auto|scroll)/)
  for (const button of html.match(/<button\b[^>]+>/g) ?? []) {
    expect(button).toContain('app-target')
    expect(button).toContain('max-w-full')
  }

  // Check the minimum space the chip requires at normal and double text size.
  // Reserve both dialog margins and the larger desktop padding even on phones.
  const chip = /<button\b[^>]*aria-pressed="true".*?<\/button>/.exec(html)![0]
  const icon = Number(/<svg[^>]*width="(\d+)"/.exec(chip)![1])
  const padding = Number(/\bpx-([\d.]+)/.exec(chip)![1]) / 4
  const gap = Number(/\bgap-([\d.]+)/.exec(chip)![1]) / 4
  expect(chip).toContain('wrap-anywhere')
  expect(chip).not.toMatch(/truncate|whitespace-nowrap/)
  for (const viewport of [320, 360, 768, 1280]) {
    for (const rem of [16, 32]) {
      const width = viewport - 5 * rem
      const fixed = 2 + icon + (padding * 2 + gap) * rem
      expect(width - fixed).toBeGreaterThanOrEqual(rem)
    }
  }
})
