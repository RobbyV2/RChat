import { expect, test } from 'bun:test'
import { Children, isValidElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { PostPhoto } from '../../components/profile_posts/photo'
import { NativePlayer } from '../../components/profile_posts/video_player'
import { AccountProvider } from '../client/react'
import { cell } from '../place/live'
import { hostedPosts } from '../profile_posts/hosted'
import type { Post } from '../profile_posts/model'
import { socialAccess } from '../profile_posts/social_access'
import { holdMedia } from '../voice_note/playback'
import { user } from './fixtures'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const poster = {
  revision: 'aa'.repeat(16),
  width: 480,
  height: 270,
  mime: 'image/jpeg',
  expires_at: 2_000_000_000,
}
const video = {
  kind: 'video' as const,
  mime: 'video/mp4',
  revision: 'bb'.repeat(16),
  size: 1024 * 1024,
  duration_ms: 65_000,
  width: 1280,
  height: 720,
  poster,
  expires_at: poster.expires_at,
  alt: 'Moonrise over a lake',
  captions: 'WEBVTT\n\n00:00.000 --> 00:05.000\nCrickets & frogs\n\n00:05.000 --> 00:10.000\nQuiet',
}
const audio = {
  ...video,
  kind: 'audio' as const,
  mime: 'audio/mpeg',
  width: 0,
  height: 0,
  poster: undefined,
}
const post: Post = {
  author: 'bob',
  user: user('bob'),
  id: '42',
  created: 1000,
  edited: null,
  audience: 'public',
  body: 'An evening walk',
  media: video,
}
const enabled = {
  profile_posts: true,
  guest_posts: true,
  public_posts: true,
  post_media: true,
  post_audio: true,
  post_video: true,
  guests_enabled: true,
}

function reader(guest: boolean) {
  testClock(1_700_000_000_000)
  const account = testAccount('alice')
  const initial = account.store.getInitialState()
  initial.settings = { ...initial.settings, ...enabled }
  if (guest) Object.assign(initial, { me: null, guest: true })
  account.store.setState({ me: initial.me, guest, settings: initial.settings })
  const source = hostedPosts(account, 'club')
  const render = (item = post) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostPhoto source={source} post={item} />
      </AccountProvider>
    )
  return { account, initial, render }
}

test('a public attachment describes the choice without revealing any media, alt text or cues', () => {
  const { render } = reader(true)
  for (const media of [video, audio]) {
    const html = render({ ...post, media })
    expect(html).toContain('Show ' + media.kind)
    expect(html).toContain('aria-expanded="false"')
    expect(html).toContain('aria-describedby=')
    expect(html).toContain('1:05')
    expect(html).toContain('1.0 MB')
    expect(html).toContain('Captions')
    expect(html).not.toMatch(/<(video|audio|track|img)\b|\bsrc=|\bposter=|\/media\?/)
    for (const hidden of [media.alt, media.revision, poster.revision, 'Crickets', 'WEBVTT'])
      expect(html).not.toContain(hidden)
  }
})

test('guest players follow the audience, site and attachment settings', () => {
  const { initial, render } = reader(true)
  for (const audience of ['profile', 'private', 'contacts'] as const)
    expect(render({ ...post, audience })).toBe('')
  for (const key of Object.keys(enabled)) {
    initial.settings = { ...initial.settings, ...enabled, [key]: false }
    expect(render().includes('Show video')).toBe(key === 'post_audio')
    expect(render({ ...post, media: audio }).includes('Show audio')).toBe(key === 'post_video')
  }
})

test('the current reader, session and live policy must permit a reveal', () => {
  const { account, initial, render } = reader(false)
  const policy = cell<typeof enabled | null>(null)
  Object.assign(socialAccess(account), policy)
  expect(render()).toContain('disabled=""')
  policy.set(enabled)
  expect(render()).toContain('Show video')
  expect(render()).not.toContain('disabled=""')
  policy.set({ ...enabled, post_video: false })
  expect(render()).toBe('')
  expect(render({ ...post, media: audio })).toContain('Show audio')
  policy.set(enabled)
  expect(render({ ...post, media: { ...video, expires_at: 1 } })).toBe('')
  expect(render({ ...post, author: 'someone-else' })).toBe('')
  Object.assign(initial, { streamer: true })
  expect(render()).toBe('')
  Object.assign(initial, { streamer: false, blocked: { bob: true } })
  expect(render()).toBe('')
  Object.assign(initial, { blocked: {} })
  account.lifetime.endSession()
  expect(render()).toBe('')
})

test('post players are passive, named and bounded, with video poster and readable captions', () => {
  for (const kind of ['audio', 'video'] as const) {
    const html = renderToStaticMarkup(
      <NativePlayer
        kind={kind}
        src="blob:recording"
        dimensions={video}
        poster="blob:still"
        track="blob:captions"
        captions={video.captions}
        alt={video.alt}
        onError={() => {}}
      />
    )
    expect(html).toContain('<' + kind + ' ')
    expect(html).toContain('aria-label="' + video.alt + '"')
    expect(html.includes('controls=""')).toBe(kind === 'video')
    if (kind === 'audio') {
      expect(html).toContain('aria-label="Play voice message"')
      expect(html).toContain('aria-label="View transcript"')
      expect(html).toContain('aria-valuetext="0:00 of 1:05"')
    }
    expect(html).toContain('preload="none"')
    expect(html).toContain('min-w-0 max-w-full')
    expect(html).not.toMatch(/autoplay|\bloop=/i)
    expect(html.includes('poster="blob:still"')).toBe(kind === 'video')
    expect(html.includes('width="1280" height="720"')).toBe(kind === 'video')
    expect(html.includes('playsInline=""')).toBe(kind === 'video')
    expect(html).toContain('<track kind="captions"')
    expect(html).toContain('src="blob:captions"')
    expect(html).toContain('Transcript')
    expect(html).toContain('Crickets &amp; frogs\nQuiet')
    expect(html).not.toMatch(/WEBVTT|00:00\.000/)
  }
})

test('a recording with no optional metadata keeps an accessible name and no empty track', () => {
  const html = renderToStaticMarkup(
    <NativePlayer kind="audio" src="blob:song" alt="" captions="" onError={() => {}} />
  )
  expect(html).toContain('aria-label="Audio attached to this post"')
  expect(html).not.toMatch(/<track|Transcript|poster=/)
})

test('hiding or replacing an active player stops playback when React detaches the element', () => {
  type MediaRef = { ref: (element: { pause: () => void }) => () => void }
  const player = NativePlayer({
    kind: 'video',
    src: 'blob:recording',
    alt: '',
    captions: '',
    onError: () => {},
  })
  const node = Children.toArray(player.props.children)[0]
  if (!isValidElement<MediaRef>(node) || node.type !== 'video') throw new Error('Missing player')
  let paused = 0
  const element = {
    pause: () => {
      paused++
    },
  }
  const ref = { current: null as typeof element | null }
  const video = node.props.ref(element)
  const audio = holdMedia(element, ref)
  expect(ref.current).toBe(element)
  expect(paused).toBe(0)
  audio?.()
  expect(ref.current).toBeNull()
  expect(paused).toBe(1)
  video()
  expect(paused).toBe(2)
})
