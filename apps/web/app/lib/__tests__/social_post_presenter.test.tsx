import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { publicationGrants, publicationOptions } from '../../components/profile_posts/composer'
import { PostCard, PostEditor } from '../../components/profile_posts/post'
import { AccountProvider } from '../client/react'
import { hostedPosts } from '../profile_posts/hosted'
import type { Post, PostSource } from '../profile_posts/model'
import { socialAccess, type SocialPolicy } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { user } from './fixtures'
import { testAccount } from './test_account'

const item: Post = {
  id: '84',
  author: 'alex',
  user: user('alex', { display_name: 'Alex García' }),
  audience: 'profile',
  created: 1_700_000_000_000,
  edited: null,
  body: 'Line one\nLine two',
}

function renderPost() {
  const account = testAccount('alex')
  const hosted = hostedPosts(account, null)
  const editor = (source: PostSource, original?: Post) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostEditor source={source} original={original} cancel={() => {}} saved={() => {}} />
      </AccountProvider>
    )
  const card = (post: Post, source = hosted) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostCard source={source} post={post} open={() => {}} edit={() => {}} />
      </AccountProvider>
    )
  return { account, hosted, editor, card }
}

test('each new post is private in its own identity and editing retains the original audience', () => {
  const { hosted, editor } = renderPost()
  const fresh = editor(hosted)
  expect(fresh).toContain('value="private" selected=""')
  expect(fresh).toContain('Only me')
  expect(fresh).not.toContain('value="contacts"')
  expect(fresh).not.toContain('ActivityPub')
  expect(fresh).not.toContain('Recommend this post')
  expect(editor(hosted, item)).toMatch(/<option value="profile"[^>]* selected=""/)
  expect(editor({ ...hosted, viewer: null })).toBe('')
  expect(editor({ ...hosted, viewer: 'sam' }, item)).toBe('')
  const peer = { ...hosted, kind: 'peer' as const, viewer: 'peer-key' }
  const personal = editor(peer)
  expect(personal).toContain('value="only_me" selected=""')
  expect(personal).toContain('P2P contacts')
  expect(personal).not.toContain('value="public"')
  expect(personal).not.toContain('Content warning')
  expect(personal).not.toContain('ActivityPub')
  expect(
    editor(peer, { ...item, user: undefined, author: peer.viewer, audience: 'contacts' })
  ).toContain('value="contacts" selected=""')
})

const policy = {
  profile_posts: true,
  public_posts: true,
  guest_posts: true,
  activitypub: true,
  activitypub_publish: true,
  recommend_posts: true,
}
const enabled = { activitypub: true, recommend: true, remote: true }
const disabled = { activitypub: false, recommend: false, remote: false }

// Provide the server-render snapshot for only this account. No network or
// global module mock is involved in presenting an enabled or revoked policy.
function writer() {
  const setup = renderPost()
  const { account } = setup
  const state = account.store.getInitialState()
  // Some controls also check site switches directly, including while a
  // change to the effective account policy is still in flight.
  const features = {
    profile_posts: true,
    public_posts: true,
    guest_posts: true,
    activitypub: true,
    post_media: true,
    post_audio: true,
    post_video: true,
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
    social_ranking: true,
    recommendations: true,
  }
  Object.assign(state, {
    token: Secret.of('presenter-fixture'),
    privacy: { profile_remote: 'known' },
    settings: {
      ...state.settings,
      ...features,
      asset_uploads: true,
      guests_enabled: true,
      polls: true,
      fed: true,
      fed_profiles: true,
    },
  })
  const preferences = {
    ...features,
    ...policy,
    chronological: true,
    activitypub_receive: true,
  }
  const access: SocialPolicy = { ...preferences, preferences, allowed: preferences }
  socialAccess(account).initial = () => access
  return { ...setup, access }
}

test('the hosted composer presents enabled features only, with existing grants ready to withdraw', () => {
  const { hosted, editor, access } = writer()
  const fresh = editor(hosted)
  expect(fresh).toContain('Add poll')
  expect(fresh).toContain('Add attachment')
  const tools = fresh.match(/role="group" aria-label="Add to post".*?<\/div>/)?.[0]
  expect(tools).toContain('Add attachment')
  expect(tools).toContain('Record voice message')
  expect(tools).toContain('Add poll')
  expect(tools).toContain('flex-wrap')
  expect(fresh).toContain('0 / 500 characters')
  expect(editor(hosted, { ...item, body: '  🎈a  ' })).toContain('2 / 500 characters')
  expect(fresh).toContain('video/mp4')
  expect(fresh).toContain('audio/mpeg')
  expect(fresh).toContain('Content warning')
  expect(fresh).toContain('value="private" selected=""')
  expect(fresh).not.toContain('Share via ActivityPub')
  expect(fresh).not.toContain('Share with other RChat sites')
  expect(fresh).not.toContain('Recommend this post')
  const published = { ...item, audience: 'public' as const, ...enabled }
  const publicEdit = editor(hosted, published)
  expect(publicEdit).toContain('Share via ActivityPub')
  expect(publicEdit).toContain('Share with other RChat sites')
  expect(publicEdit).toContain('Recommend this post')
  expect(publicEdit.match(/checked=""/g)).toHaveLength(3)
  expect(publicEdit).not.toContain('Add poll')
  access.post_media = false
  expect(editor(hosted)).toContain('Add poll')
  expect(editor(hosted)).not.toContain('Add attachment')
  access.post_media = true
  access.post_polls = access.post_video = access.post_audio = false
  const limited = editor(hosted)
  expect(limited).not.toContain('Add poll')
  expect(limited).toContain('Add attachment')
  expect(limited).not.toContain('video/mp4')
  expect(limited).not.toContain('audio/mpeg')
  access.post_media = access.public_posts = false
  const revoked = editor(hosted, published)
  expect(revoked).not.toContain('Add attachment')
  expect(revoked).not.toContain('Share via ActivityPub')
  expect(revoked).not.toContain('Recommend this post')
  expect(revoked).toContain('Choose a smaller audience')
})

test('a public audience and a permissive policy never opt in a new post', () => {
  const options = publicationOptions(policy, 'public', true)
  expect(options).toEqual(enabled)
  expect(publicationGrants(options, {})).toEqual(disabled)
  for (const kind of ['activitypub', 'remote', 'recommend'] as const)
    expect(publicationGrants(options, { [kind]: true })).toEqual({ ...disabled, [kind]: true })
  expect(publicationOptions(policy, 'public', false)).toEqual({ ...enabled, remote: false })
  expect(publicationOptions(policy, 'public', true, undefined, true)).toEqual({
    ...enabled,
    recommend: false,
  })
})

test('changing audience or losing account access revokes even previously checked grants', () => {
  for (const audience of ['profile', 'private', 'contacts', 'only_me'] as const)
    expect(publicationGrants(publicationOptions(policy, audience, true), enabled)).toEqual(disabled)
  for (const access of [
    null,
    { ...policy, profile_posts: false },
    { ...policy, public_posts: false },
    { ...policy, guest_posts: false },
  ])
    expect(publicationGrants(publicationOptions(access, 'public', true), enabled)).toEqual(disabled)
  for (const field of ['activitypub', 'activitypub_publish', 'recommend_posts'] as const) {
    const options = publicationOptions({ ...policy, [field]: false }, 'public', true)
    expect(publicationGrants(options, enabled)).toEqual({
      ...enabled,
      [field === 'recommend_posts' ? 'recommend' : 'activitypub']: false,
    })
  }
})

test('edits can retain or withdraw sharing without enrolling older posts', () => {
  const existing = { ...item, audience: 'public' as const, activitypub: true, recommend: true }
  const options = publicationOptions(policy, 'public', true, existing)
  expect(publicationGrants(options, existing)).toEqual({ ...enabled, remote: false })
  expect(publicationGrants(options, {})).toEqual(disabled)
  expect(publicationOptions(policy, 'public', true, { ...item, audience: 'public' })).toEqual(
    disabled
  )
  expect(publicationOptions(policy, 'public', true, { ...item, ...enabled })).toEqual(disabled)
  const { hosted, editor } = renderPost()
  const pending = editor(hosted, { ...existing, content_warning: 'Warning text', sensitive: true })
  expect(pending).toContain('value="Warning text"')
  expect(pending).toContain('checked=""')
  expect(pending).toContain('value="public" disabled="" selected=""')
  expect(pending).toContain('type="submit" disabled=""')
  expect(pending).not.toContain('Share via ActivityPub')
})

test('a post presents an accessible byline, qualified handle, readable plain text and owner actions', () => {
  const { hosted, card } = renderPost()
  const markup = card(item)
  expect(markup).toContain('<article aria-labelledby=')
  expect(markup).toContain('Alex García')
  expect(markup).toContain('@alex@instance.test')
  expect(markup).toContain('Open profile for')
  expect(markup).toContain('<time dateTime="2023-11-14T22:13:20.000Z"')
  expect(markup).toContain(item.body)
  expect(markup).toContain('whitespace-pre-wrap')
  expect(markup).toContain('wrap-anywhere')
  expect(markup).toContain('Edit post')
  expect(markup).toContain('Delete post')
  const other = card({ ...item, audience: 'public' }, { ...hosted, viewer: null })
  expect(other).toContain('Copy post link')
  expect(other).not.toContain('Edit post')
  expect(other).not.toContain('Delete post')
})

test('a changed or expired account cannot reopen a draft or act as the author', () => {
  for (const change of [
    { guest: true },
    { signedOut: true },
    { authExpired: true },
    { me: null },
  ]) {
    const { account, editor, hosted, card } = renderPost()
    Object.assign(account.store.getInitialState(), change)
    expect(editor(hosted, item)).toBe('')
    expect(card(item)).not.toMatch(/Edit post|Delete post/)
  }
})

test('ranked posts show their reason, with attached media only offered on demand', () => {
  const { card } = writer()
  const post: Post = {
    ...item,
    audience: 'public',
    recommendation: 'Popular among people you follow',
    media: {
      kind: 'audio',
      mime: 'audio/mpeg',
      revision: 'private-revision',
      expires_at: 2_000_000_000,
      duration_ms: 65_000,
      size: 1000,
      width: 0,
      height: 0,
    },
  }
  const ranked = card(post)
  expect(ranked).toContain('Popular among people you follow')
  expect(ranked).toContain('Show audio')
  expect(ranked).not.toMatch(/<audio|private-revision/)
  expect(card({ ...post, sensitive: true })).not.toMatch(
    /Popular among|Show audio|private-revision/
  )
})

test('a warning or sensitive flag withholds text, media and interaction content from initial markup', () => {
  const { card } = renderPost()
  for (const guard of [
    { sensitive: true },
    { content_warning: 'Spoilers for the final episode' },
  ]) {
    const warned = {
      ...item,
      ...guard,
      image: {
        revision: 'private-revision',
        mime: 'image/png',
        width: 50,
        height: 50,
        expires_at: 2_000_000_000,
      },
      tags: ['hiddentag'],
    }
    const html = card(warned)
    expect(html).toContain('Show post')
    expect(html).toContain('aria-expanded="false"')
    expect(html).toContain(guard.content_warning ?? 'Sensitive content')
    expect(html).not.toContain('Line one')
    expect(html).not.toContain('Show photo')
    expect(html).not.toContain('private-revision')
    expect(html).not.toContain('hiddentag')
    expect(html).not.toContain('<img')
    expect(html).toContain('Edit post')
  }
})

test('hosted interactions follow the body once and stay behind the same warning as the post', () => {
  const { account, card, access } = writer()
  const published: Post = {
    ...item,
    audience: 'public',
    tags: ['localwalks'],
    poll: {
      options: ['Meadow path', 'Coastal path'],
      choices: [],
      multiple: false,
      closed: false,
      expires_at: 2_000_000_000,
      results: 'after_vote',
    },
    stats: {
      replies: 3,
      favourites: 4,
      boosts: 1,
      favourited: false,
      boosted: false,
      bookmarked: false,
    },
  }
  const html = card(published)
  expect(html.match(/Meadow path/g)).toHaveLength(1)
  expect(html.indexOf('Meadow path')).toBeGreaterThan(html.indexOf(item.body))
  expect(html.match(/3 replies/g)).toHaveLength(1)
  expect(html).toContain('localwalks')
  expect(html).toContain('Bookmark privately')
  const buttons = html.match(/<button\b[^>]*>.*?<\/button>/gs) ?? []
  for (const [label, icon, count] of [
    ['Favourite', 'heart', 4],
    ['Boost publicly', 'repeat-2', 1],
  ] as const) {
    const button = buttons.find(button => button.includes(`aria-label="${label} · ${count}"`))
    expect(button).toContain('aria-pressed="false"')
    expect(button).toContain('lucide-' + icon)
    expect(button).toContain('>' + count + '</span>')
  }
  const hidden = /Meadow path|3 replies|localwalks|Bookmark privately/
  expect(card({ ...published, sensitive: true })).not.toMatch(hidden)
  expect(card({ ...published, content_warning: 'Spoiler' })).not.toMatch(hidden)
  // A site switch can change before the effective account policy refreshes.
  const state = account.store.getInitialState()
  state.settings = { ...state.settings, post_replies: false }
  const repliesOff = card(published)
  expect(repliesOff).not.toContain('3 replies')
  expect(repliesOff).toContain('Meadow path')
  access.profile_posts = false
  expect(card(published)).not.toMatch(hidden)
})

test('the byline, buttons and multilingual body can reflow at normal and double text size', () => {
  const { card, hosted, editor } = writer()
  const html = card({
    ...item,
    user: user('alex', { display_name: 'á'.repeat(100) }),
    body: 'ك'.repeat(500),
  })
  expect(html).toContain('min-w-0')
  expect(html).toContain('truncate')
  expect(html).toContain('flex-wrap')
  expect(html).toContain('dir="auto"')
  expect(html).toContain('dir="ltr"')
  expect(html).not.toContain('overflow-y-auto')
  const form = editor(hosted)
  expect(form).toMatch(/<select[^>]*min-w-0[^>]*w-full/)
  expect(form).toMatch(/type="submit"[^>]*max-w-full/)
  // Reserve outer margins and both levels of panel padding on phones as well.
  const avatar = Number(/aria-hidden="true" style="width:(\d+)px;height:\1px"/.exec(html)?.[1])
  expect(avatar).toBe(40)
  expect(html).toMatch(/dir="ltr"[^>]*wrap-anywhere[^>]*>@alex@instance.test/)
  for (const width of [320, 360, 768, 1280]) {
    for (const rem of [16, 32]) {
      const inner = width - 5 * rem
      expect(inner - avatar - rem).toBeGreaterThanOrEqual(rem)
      if (inner < 3 * 44 + 4 * rem) {
        expect(html).toMatch(/<footer[^>]*flex-wrap/)
        expect(html).toMatch(/<header[^>]*flex-wrap/)
        expect(form).toMatch(/flex-wrap[^>]*vt-wide/)
      }
    }
  }
})
