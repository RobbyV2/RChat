import { expect, test } from 'bun:test'
import type { ComponentProps } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { BrowsePages } from '../../components/profile_posts/browse'
import { PostList, ProfilePage } from '../../components/profile_posts/list'
import { People, PersonRow, peopleQuery } from '../../components/profile_posts/people'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import { blank } from '../p2p/contacts'
import { constant } from '../place/live'
import { feedReaders, type FeedReader } from '../profile_posts/readers'
import type { FeedPermissions } from '../profile_posts/timeline'
import { user } from './fixtures'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const policy: FeedPermissions = {
  profile_posts: true,
  social_feed: true,
  post_follows: true,
  post_search: true,
  post_media: true,
  post_audio: true,
  post_video: true,
  public_posts: true,
  guest_posts: true,
  post_bookmarks: false,
  post_favorites: false,
  post_notices: false,
  social_ranking: false,
  recommendations: false,
  chronological: true,
  activitypub: false,
  activitypub_receive: false,
}

function hosted() {
  const account = testAccount('alex', 'https://one.test')
  return feedReaders([account], () => constant(policy)).get()[0]
}

const show = (reader: FeedReader) =>
  renderToStaticMarkup(
    <AccountProvider session={reader.account}>
      <P2pProvider identity={reader.app}>
        <People reader={reader} open={() => {}} />
      </P2pProvider>
    </AccountProvider>
  )

test('search accepts local handles, counts characters, and leaves P2P names untouched', () => {
  const local = (text: string) => peopleQuery(text, 'one.test')
  expect(local('  @Mira@ONE.TEST ')).toEqual({ term: 'Mira', problem: null })
  expect(local(' @zoë ')).toEqual({ term: 'zoë', problem: null })
  expect(local('ا ب').term).toBe('ا ب')
  expect(local('🐱').problem).toContain('at least 2')
  expect(local('🐱'.repeat(32)).problem).toBeNull()
  expect(local('🐱'.repeat(33)).problem).toContain('at most 32')
  expect(local(' @mira@two.test ').problem).toContain('that site')
  expect(local('mi\0ra').problem).toContain('invalid')
  expect(peopleQuery('  @mira@two.test ', null)).toEqual({ term: '@mira@two.test', problem: null })
  expect(peopleQuery(' 李 ', null)).toEqual({ term: '李', problem: null })
})

test('discovery names its search and hint and respects independent account switches', () => {
  const reader = hosted()
  const html = show(reader)
  expect(html).toContain('role="search" aria-label="Find a local account"')
  expect(html).toContain('type="search"')
  const hint = /aria-describedby="([^"]+)"/.exec(html)?.[1]
  expect(html).toContain('<p id="' + hint + '" aria-live="polite"')
  expect(html).toContain('People you follow')
  expect(html).toMatch(/<button[^>]+type="submit"[^>]+disabled/)
  const follows = show({ ...reader, policy: { ...policy, post_search: false } })
  expect(follows).toContain('People you follow')
  expect(follows).not.toContain('<form')
  const search = show({ ...reader, policy: { ...policy, post_follows: false } })
  expect(search).toContain('Find a local account')
  expect(search).not.toContain('People you follow')
  expect(show({ ...reader, source: { ...reader.source, viewer: null } })).not.toContain('<form')
  reader.account.lifetime.endSession()
  expect(show(reader)).not.toContain('<form')
})

const row = (
  reader: FeedReader,
  person: ComponentProps<typeof PersonRow>['person'],
  following = true
) =>
  renderToStaticMarkup(
    <AccountProvider session={reader.account}>
      <P2pProvider identity={reader.app}>
        <PersonRow
          reader={reader}
          person={person}
          following={following}
          open={() => {}}
          posts={() => {}}
          unfollowed={() => {}}
        />
      </P2pProvider>
    </AccountProvider>
  )

test('each action names the right person and a stale row cannot open another profile', () => {
  const reader = hosted()
  const person = { author: 'zoë', user: user('zoë', { display_name: 'Zoë Jones' }) }
  const html = row(reader, person)
  expect(html).toContain('Open profile for')
  expect(html).toContain('Zoë Jones')
  expect(html).toContain('@zoë@one.test')
  expect(html).toContain('Unfollow')
  const actions = [...html.matchAll(/aria-labelledby="(\S+) (\S+)"/g)]
  expect(actions).toHaveLength(2)
  expect(actions[0][2]).toBe(actions[1][2])
  for (const [, label, identity] of actions) {
    expect(html).toContain('id="' + label + '"')
    expect(html).toContain('id="' + identity + '"')
  }
  const found = row(reader, person, false)
  expect(found).toContain('Posts')
  expect(found).not.toContain('Unfollow')
  expect(row(reader, { ...person, author: 'different' })).toBe('')
  reader.account.store.setState({ blocked: { zoë: true } })
  expect(row(reader, person)).toBe('')
})

test('long identities and their actions have independent wrap points at 100% and 200% text', () => {
  const reader = hosted()
  const name = 'ف'.repeat(96)
  const author = 'a'.repeat(100)
  const html = row(reader, { author, user: user(author, { display_name: name }) })
  expect(html).toContain(name)
  expect(html).toContain('@' + author + '@one.test')
  expect(html).toMatch(/dir="auto"[^>]+truncate/)
  expect(html).toMatch(/dir="ltr"[^>]+wrap-anywhere/)
  expect(html).not.toMatch(/overflow-y-auto|whitespace-nowrap/)
  expect(html.match(/<button[^>]+app-target/g)).toHaveLength(3)
  const avatar = Number(/<img[^>]+width="(\d+)"/.exec(html)?.[1])
  const basis = Number(/\bbasis-(\d+)/.exec(html)?.[1]) / 4
  expect(avatar).toBeGreaterThan(0)
  expect(basis).toBeGreaterThan(0)
  for (const width of [320, 360, 768, 1280]) {
    for (const rem of [16, 32]) {
      // Reserve panel insets, the fixed avatar and a gap, even on a narrow phone.
      const available = width - 4 * rem
      expect(available - avatar - rem).toBeGreaterThan(rem)
      if (basis * rem > available) expect(html).toMatch(/min-w-0 max-w-full grow basis-/)
      // Two touch controls need at least 44 px each before text and icons.
      if (basis * rem + 88 + rem > available) {
        expect(html).toMatch(/<li[^>]+flex-wrap/)
        expect(html.match(/flex-wrap/g)?.length).toBeGreaterThanOrEqual(2)
      }
    }
  }
})

const access = { profile_posts: true, post_follows: true, post_rss: true, social_feed: true }
const empty = { items: [], following: false, next: null }

function profile(reader: FeedReader, props: Partial<ComponentProps<typeof ProfilePage>> = {}) {
  return renderToStaticMarkup(
    <AccountProvider session={reader.account}>
      <ProfilePage
        source={reader.source}
        view={{ author: 'mira' }}
        page={empty}
        access={access}
        older={false}
        open={() => {}}
        write={() => {}}
        focus={() => {}}
        refresh={() => {}}
        {...props}
      />
    </AccountProvider>
  )
}

test('a profile only offers known follow state and leaves unfollow available after opt-out', () => {
  const reader = hosted()
  const html = profile(reader)
  expect(html).toContain('>Follow<')
  expect(html).toContain('Copy profile link')
  expect(html).not.toContain('New post')
  expect(html).not.toContain('Copy public RSS link')
  expect(profile(reader, { page: { items: [], next: null } })).not.toContain('>Follow<')
  expect(profile(reader, { access: null })).not.toContain('>Follow<')
  const off = { ...access, post_follows: false }
  expect(profile(reader, { access: off })).not.toContain('>Follow<')
  expect(profile(reader, { access: off, page: { ...empty, following: true } })).toContain(
    'Unfollow'
  )
  const own = profile(reader, { view: { author: 'alex' } })
  expect(own).toContain('New post')
  expect(own).not.toContain('>Follow<')
  expect(profile(reader, { view: { author: 'alex' }, write: undefined })).not.toContain('New post')
})

test('copying a profile is scoped to visible hosted profiles, never a post permalink', () => {
  const reader = hosted()
  const state = reader.account.store.getInitialState()
  expect(profile(reader)).toContain('Copy profile link')
  expect(profile(reader, { view: { author: 'mira', id: '8' } })).not.toContain('Copy profile link')
  state.streamer = true
  expect(profile(reader)).not.toContain('Copy profile link')
  state.streamer = false
  state.blocked = { mira: true }
  expect(profile(reader)).not.toContain('Copy profile link')
})

test('guests, missing permalinks, empty pages and offline contacts have distinct states', () => {
  const reader = hosted()
  const source = { ...reader.source, viewer: null }
  const guest = profile(reader, { source, access: null })
  expect(guest).toContain('No public posts to show.')
  expect(guest).not.toMatch(/New post|>Follow<|Unfollow|Edit post|Delete post/)
  const hidden = profile(reader, { source, view: { author: 'mira', id: '42' }, page: null })
  expect(hidden).toContain('This post is unavailable.')
  expect(hidden).not.toContain('<button')
  expect(profile(reader, { older: true })).toContain('No visible posts on this page')
  expect(profile(reader, { view: null })).toContain('Follow people from their profiles')
  const direct = renderToStaticMarkup(
    <AccountProvider session={reader.account}>
      <PostList source={source} view={{ author: 'mira', id: '42' }} open={() => {}} compose />
    </AccountProvider>
  )
  expect(direct).toContain('aria-label="Refresh posts"')
  expect(direct).not.toMatch(/@alex|New post|Edit post|Unfollow/)
  const peer = { ...reader.source, kind: 'peer' as const }
  const offline = profile(reader, { source: peer, access: null })
  expect(offline).toContain('>Follow<')
  expect(offline).toContain('while contacts are connected')
  expect(offline).not.toMatch(/Copy profile link|RSS/)
  expect(profile(reader, { source: peer, page: null })).toContain('Check that you and this contact')
})

test('P2P search and contact actions have no hosted handle or profile URL', () => {
  const reader = hosted()
  const app = createPeerFixture(reader.account, 'alex')
  const contact = { ...blank('abcdef123456789', 1), name: 'Travel', state: 'mutual' as const }
  app.useP2p.setState({ contacts: [contact], me: 'owner' })
  Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
  const peer = {
    ...reader,
    app,
    policy: undefined,
    source: { ...reader.source, kind: 'peer' as const, viewer: 'owner' },
  }
  expect(show(peer)).toContain('Find a P2P contact')
  const html = row(peer, { author: contact.ik })
  expect(html).toContain('Travel')
  expect(html).toContain('abcdef12')
  expect(html).toContain('Open contact for')
  expect(html).not.toMatch(/@one.test|abcdef123456789|href=/)
})

test('cursor navigation never exposes a cursor and always offers a way back from a later page', () => {
  const pages = (cursors: string[], next: string | null, people = false) =>
    renderToStaticMarkup(
      <BrowsePages
        label={people ? 'People pages' : 'Post pages'}
        cursors={cursors}
        next={next}
        move={() => {}}
      />
    )
  expect(pages([], null)).toBe('')
  expect(pages([], 'cursor-a')).toContain('Older posts')
  expect(pages(['cursor-a'], null)).toContain('Newer posts')
  const html = pages(['cursor-a'], 'cursor-b', true)
  expect(html).toContain('<nav aria-label="People pages"')
  expect(html).toContain('Previous people')
  expect(html).toContain('More people')
  expect(html).not.toMatch(/cursor-a|cursor-b/)
})

test('both directions use matching buttons with icons across the feed', () => {
  for (const label of [
    'Following pages',
    'Remote profile pages',
    'Notification pages',
    'Channel update pages',
    'Hashtag pages',
    'People pages',
    'Post pages',
  ] as const) {
    const html = renderToStaticMarkup(
      <BrowsePages label={label} cursors={[2]} next={3} move={() => {}} />
    )
    expect(html).toContain('aria-label="' + label + '"')
    const styles = [...html.matchAll(/<button[^>]+class="([^"]+)"[^>]*><svg/g)].map(match =>
      match[1].replace('ml-auto ', '')
    )
    expect(styles).toHaveLength(2)
    expect(styles[0]).toEqual(styles[1])
  }
})
