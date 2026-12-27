import { expect, test } from 'bun:test'
import type { ReactNode } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  HostedProfileTabs,
  ProfilePostDialog,
  PublicPostPage,
  useHostedProfileAccess,
  type ProfileSection,
} from '../../components/profile_posts'
import { ProfileTabs } from '../../components/profile_posts/tabs'
import { AccountProvider } from '../client/react'
import { hostedPosts } from '../profile_posts/hosted'
import { socialAccess, type SocialPolicy } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { user } from './fixtures'
import { testAccount } from './test_account'

const preferences = {
  guest_posts: true,
  public_posts: true,
  post_media: true,
  post_video: true,
  post_audio: true,
  post_rss: true,
  post_follows: true,
  post_replies: true,
  post_boosts: true,
  post_favorites: true,
  post_tags: true,
  post_search: true,
  post_polls: true,
  post_notices: true,
  post_bookmarks: true,
  social_feed: true,
  social_ranking: false,
  recommendations: false,
  recommend_posts: false,
  activitypub: false,
  activitypub_publish: false,
  activitypub_receive: false,
  chronological: true,
}

const allowed = { ...preferences, profile_posts: true, preferences, allowed: preferences }
const target = { kind: 'hosted', author: 'alex', id: '42' } as const

function profile() {
  const account = testAccount('alex')
  const { store } = account
  const token = Secret.of('profile-test')
  account.api.setToken(token)
  store.setState(s => ({
    token,
    settingsLoaded: true,
    settings: {
      ...s.settings,
      guests_enabled: true,
      profile_posts: true,
      guest_posts: true,
      public_posts: true,
    },
  }))
  // Supply this fixture's SSR snapshot only. No policy request or shared mock.
  const scope = socialAccess(account)
  const policy = (value: SocialPolicy | null) => {
    scope.initial = () => value
  }
  policy(allowed)
  const guest = (visiting = true) => {
    account.api.setToken(null)
    store.setState({ me: null, guest: visiting, token: null })
  }
  const render = (content: ReactNode) => {
    Object.assign(store.getInitialState(), store.getState())
    return renderToStaticMarkup(<AccountProvider session={account}>{content}</AccountProvider>)
  }
  const tabs = (initial: ProfileSection, author = 'alex') =>
    render(
      <HostedProfileTabs
        user={user(author, { display_name: 'Profile author' })}
        server="club"
        initial={initial}
      >
        <h3>Profile details</h3>
      </HostedProfileTabs>
    )
  return { account, store, render, tabs, guest, policy }
}

function selected(html: string, title: string, labels: string[]) {
  const tabs = html.match(/<button[^>]*role="tab"[^>]*>.*?<\/button>/g) ?? []
  expect(tabs.map(tab => tab.replace(/<[^>]*>/g, ''))).toEqual(labels)
  const panels = html.match(/<div[^>]*role="tabpanel"[^>]*>/g) ?? []
  expect(panels).toHaveLength(tabs.length)
  expect(tabs.filter(tab => tab.includes('tabindex="0"'))).toHaveLength(1)
  for (const [i, tab] of tabs.entries()) {
    const active = labels[i] === title
    expect(tab).toContain('aria-selected="' + active + '"')
    expect(tab).toContain('tabindex="' + (active ? 0 : -1) + '"')
    expect(panels[i]).toContain('id="' + /aria-controls="([^"]+)"/.exec(tab)?.[1] + '"')
    expect(panels[i]).toContain('aria-labelledby="' + / id="([^"]+)"/.exec(tab)?.[1] + '"')
    expect(panels[i].includes('hidden=""')).toBe(!active)
  }
}

test('each section has one keyboard entry and a named panel with only its active content mounted', () => {
  const { tabs } = profile()
  const labels = ['Profile', 'Posts', 'Following']
  const details = tabs('profile')
  selected(details, 'Profile', labels)
  expect(details).toContain('Profile details')
  expect(details).not.toContain('Profile author')
  expect(details).not.toContain('Post controls')
  const posts = tabs('posts')
  selected(posts, 'Posts', labels)
  expect(posts).toContain('Posts by ')
  expect(posts).toContain('Profile author')
  expect(posts).not.toContain('Profile details')
  const following = tabs('following')
  selected(following, 'Following', labels)
  expect(following).toContain('Posts from people you follow')
  expect(following).not.toContain('Profile author')
  expect(following).not.toContain('Profile details')
  const composer = tabs('new')
  selected(composer, 'Posts', labels)
  expect(composer).toContain('New post')
  expect(composer).not.toContain('Profile details')
})

test('the viewer cannot select Following or an editor for a different or newly restricted author', () => {
  const { tabs, store, policy } = profile()
  for (const initial of ['following', 'new'] as const) {
    const other = tabs(initial, 'jo')
    selected(other, 'Posts', ['Profile', 'Posts'])
    expect(other).not.toContain('New post')
    expect(other).not.toContain('Posts from people you follow')
  }
  for (const gate of ['post_follows', 'social_feed']) {
    policy({ ...allowed, [gate]: false })
    selected(tabs('following'), 'Posts', ['Profile', 'Posts'])
    expect(tabs('new')).toContain('New post')
  }
  for (const value of [null, { ...allowed, profile_posts: false }]) {
    policy(value)
    const hidden = tabs('new')
    selected(hidden, 'Profile', ['Profile'])
    expect(hidden).not.toContain('New post')
  }
  policy(allowed)
  store.setState({ blocked: { jo: true } })
  selected(tabs('posts', 'jo'), 'Profile', ['Profile'])
})

test('the expanded profile shares its shortcut gates and respects a profile edit restriction', () => {
  const { account, store, render } = profile()
  function Expanded() {
    const access = useHostedProfileAccess('alex')
    return (
      <HostedProfileTabs user={user('alex')} server={null} initial="new" access={access}>
        Profile details
      </HostedProfileTabs>
    )
  }
  expect(render(<Expanded />)).toContain('New post')
  store.setState({
    accountRules: {
      username: 'alex',
      session: account.lifetime.sessionMark(),
      value: {
        label: null,
        message: null,
        restricted: ['profile_edits'],
        values: { profile_edits: false },
        unenforceable: [],
        listed: { count: 0, items: [], more: false },
        auto_join: { count: 0, items: [], more: false },
        rev: 1,
      },
    },
  })
  const locked = render(<Expanded />)
  selected(locked, 'Posts', ['Profile', 'Posts', 'Following'])
  expect(locked).not.toContain('New post')
  expect(locked).not.toContain('<textarea')
  store.setState({ authExpired: true })
  selected(render(<Expanded />), 'Profile', ['Profile'])
})

test('guest posts are read-only, subject to every public gate and never a login fallback', () => {
  const { account, guest, store, tabs, render } = profile()
  function Shortcuts() {
    const access = useHostedProfileAccess('alex')
    return <span>{[access.posts, access.following, access.compose].join('/')}</span>
  }
  expect(render(<Shortcuts />)).toContain('true/true/true')
  for (const visiting of [true, false]) {
    guest(visiting)
    expect(render(<Shortcuts />)).toContain('true/false/false')
    selected(tabs('new'), 'Posts', ['Profile', 'Posts'])
    expect(tabs('new')).not.toContain('New post')
    const settings = store.getState().settings
    for (const gate of ['guests_enabled', 'profile_posts', 'guest_posts', 'public_posts']) {
      store.setState({ settings: { ...settings, [gate]: false } })
      expect(render(<Shortcuts />)).toContain('false/false/false')
      expect(render(<PublicPostPage target={target} />)).not.toContain('Post controls')
    }
    store.setState({ settings })
  }
  account.credentialTarget = 'alex'
  expect(render(<Shortcuts />)).toContain('false/false/false')
  account.credentialTarget = null
  account.api.setToken(Secret.of('login-in-progress'))
  expect(render(<Shortcuts />)).toContain('false/false/false')
})

test('peer sections need no hosted policy and work with no profile body', () => {
  const { account, policy, render } = profile()
  policy(null)
  const source = { ...hostedPosts(account, null), kind: 'peer' as const, viewer: 'peer-key' }
  const show = (initial: ProfileSection, author = 'peer-key') =>
    render(
      <ProfileTabs
        author={author}
        name="Peer author"
        initial={initial}
        source={source}
        open={() => {}}
      />
    )
  selected(show('profile'), 'Posts', ['Posts', 'Following'])
  selected(show('following'), 'Following', ['Posts', 'Following'])
  selected(show('following', 'another-key'), 'Posts', ['Posts'])
  expect(show('new')).toContain('P2P contacts')
  expect(show('new', 'another-key')).not.toContain('New post')
})

test('a public permalink keeps its sign-in destination and never includes peer identifiers', () => {
  const { guest, render, store } = profile()
  guest(false)
  const page = render(<PublicPostPage target={target} />)
  expect(page).toMatch(/<h1[^>]*>Profile post<\/h1>/)
  expect(page).toContain('Sign in to RChat')
  expect(page).toContain('%2Fusers%2Falex%2Fposts%2F42%2F')
  expect(page).toContain('Post controls')
  expect(page).not.toContain('New post')
  expect(store.getState()).toMatchObject({ guest: false, me: null, token: null })
  const peer = render(
    <PublicPostPage target={{ kind: 'peer', author: 'secret-key', id: 'private-id' }} />
  )
  expect(peer).not.toContain('secret-key')
  expect(peer).not.toContain('private-id')
  expect(peer).not.toContain('Post controls')
  expect(peer).not.toContain('Sign in to RChat')
})

test('desktop and full-screen mobile post shells give media one bounded reading column', () => {
  const { guest, tabs, render } = profile()
  const dialog = render(<ProfilePostDialog target={target} onClose={() => {}} />)
  expect(dialog).toContain('role="dialog"')
  expect(dialog).toContain('aria-modal="true"')
  expect(dialog).toContain('sm:max-w-2xl')
  expect(dialog).toContain('h-full')
  expect(dialog).toContain('aria-label="Close"')
  expect(dialog.match(/overflow-y-auto/g)).toHaveLength(1)
  guest(false)
  const page = render(<PublicPostPage target={target} />)
  expect(page.match(/overflow-y-auto/g)).toHaveLength(1)
  expect(page).toContain('w-full max-w-2xl')
  const mobile = tabs('posts', 'a'.repeat(32))
  expect(mobile).toMatch(/role="tablist"[^>]*flex-wrap/)
  expect(mobile).toContain('min-w-0 max-w-full')
  expect(mobile).toContain('wrap-anywhere')
  expect(mobile).toContain('truncate')
  expect(mobile).not.toContain('overflow-y-auto')
  // The full-width tabs can wrap onto their own line. Even allowing for
  // desktop dialog margins and padding, leave a touch target and text room.
  const button = /<button[^>]*role="tab".*?<\/button>/.exec(mobile)![0]
  const padding = Number(/\bpx-([\d.]+)/.exec(button)![1]) / 4
  expect(button).toContain('app-target')
  expect(button).toContain('max-w-full grow')
  expect(button).toContain('wrap-anywhere')
  for (const viewport of [320, 360, 768, 1280]) {
    for (const rem of [16, 32]) {
      const column = Math.min(viewport - 2 * rem, 42 * rem) - 3 * rem
      expect(column).toBeGreaterThanOrEqual(Math.max(44, 2.75 * rem))
      expect(column - 2 * padding * rem).toBeGreaterThanOrEqual(rem)
    }
  }
})
