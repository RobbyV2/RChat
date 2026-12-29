import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PollEditor, PostPoll } from '../../components/profile_posts/interaction/polls'
import { PostCard } from '../../components/profile_posts/post'
import { ops } from '../api/gen'
import { AccountProvider } from '../client/react'
import { cell } from '../place/live'
import { hostedPosts } from '../profile_posts/hosted'
import type { Post } from '../profile_posts/model'
import {
  pollProblem,
  pollView,
  updatePoll,
  validBallot,
  warningProblem,
  type ProfilePoll,
} from '../profile_posts/polls'
import { socialAccess } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const now = 1_700_000_000_000
const poll: ProfilePoll = {
  options: ['Museum', 'Park', 'Pier'],
  multiple: true,
  expires_at: now / 1000 + 60,
  results: 'after_vote',
  closed: false,
  choices: [0, 2],
  voters: 4,
  counts: [3, 2, 4],
}
const post: Post = {
  id: '7',
  author: 'alice',
  user: user('alice'),
  body: 'Which stops?',
  audience: 'public',
  created: now,
  edited: null,
  poll,
}

function reader(viewer: string | null) {
  const time = testClock(now)
  const account = testAccount(viewer ?? 'guest')
  const initial = account.store.getInitialState()
  const enabled = { profile_posts: true, post_polls: true, polls: true, guest_posts: true }
  Object.assign(initial, {
    guest: !viewer,
    me: viewer ? initial.me : null,
    token: viewer ? Secret.of('poll-reader') : null,
    settings: { ...initial.settings, ...enabled, guests_enabled: true },
  })
  account.store.setState({
    guest: !viewer,
    me: initial.me,
    token: initial.token,
    settings: initial.settings,
  })
  const policy = cell<typeof enabled | null>(enabled)
  Object.assign(socialAccess(account), policy)
  const source = hostedPosts(account, null)
  const render = (item = post) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostPoll source={source} post={item} />
      </AccountProvider>
    )
  return { account, source, render, time, policy, initial }
}

test('warning and option limits count Unicode code points and reject invalid lines', () => {
  const draft = { options: ['A', '🎉'.repeat(100)], expires_in: 60 }
  expect(pollProblem(draft)).toBeNull()
  expect(pollProblem({ ...draft, expires_in: 2592000 })).toBeNull()
  for (const expires_in of [59, 60.5, 2592001, NaN])
    expect(pollProblem({ ...draft, expires_in })).toBeTruthy()
  for (const options of [
    ['A'],
    ['A', ' a '],
    ['A', ' '],
    ['A', 'one\ntwo'],
    ['A', '🎉'.repeat(101)],
    Array.from({ length: 21 }, (_, i) => String(i)),
  ])
    expect(pollProblem({ ...draft, options })).toBeTruthy()
  expect(warningProblem('')).toBeNull()
  expect(warningProblem('🎉'.repeat(200))).toBeNull()
  for (const text of ['🎉'.repeat(201), 'a\0b', 'a\nb', 'a\u2028b', '\ud800'])
    expect(warningProblem(text)).toBeTruthy()
})

test('only distinct in-range choices are valid, and results respect the viewer and server clock', () => {
  for (const ballot of [[], [0, 0], [-1], [3], [0.5]]) expect(validBallot(poll, ballot)).toBe(false)
  expect(validBallot(poll, [2, 0])).toBe(true)
  expect(validBallot({ ...poll, multiple: false }, [0, 1])).toBe(false)
  expect(pollView(poll, false, now)).toEqual({ choices: [], totals: null, closed: false })
  expect(pollView(poll, true, now).totals?.voters).toBe(4)
  expect(pollView({ ...poll, results: 'always' }, false, now).totals?.voters).toBe(4)
  const hidden = { ...poll, results: 'after_close' as const }
  expect(pollView(hidden, true, now).totals).toBeNull()
  expect(pollView(hidden, true, now + 60000).closed).toBe(true)
  expect(pollView(hidden, true, now + 60000).totals).toBeNull()
  expect(pollView({ ...hidden, closed: true }, false, now).totals?.counts).toEqual([3, 2, 4])
})

test('guests can read public options and released totals without revealing selections or controls', () => {
  const { render, initial } = reader(null)
  const html = render()
  expect(html).toContain('Museum')
  expect(html).toContain('Sign in to vote')
  expect(html).not.toMatch(/Your vote|4 voters|input|button|75%/)
  const final = render({ ...post, poll: { ...poll, closed: true } })
  expect(final).toContain('Poll closed')
  expect(final).toContain('4 voters')
  expect(final).toContain('75%')
  expect(final).not.toMatch(/Your vote|Sign in to vote|input|button/)
  expect(render({ ...post, audience: 'profile' })).toBe('')
  expect(render({ ...post, audience: 'private' })).toBe('')
  initial.settings = { ...initial.settings, guest_posts: false }
  expect(render()).toBe('')
})

test('the article hides text, ballot, results and attachments until a warning is opened', () => {
  const { account, source } = reader(null)
  const render = (item: Post) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostCard post={item} source={source} open={() => {}} />
      </AccountProvider>
    )
  expect(render(post)).toContain('Museum')
  for (const fields of [{ sensitive: true }, { content_warning: 'Trip spoilers' }]) {
    const html = render({
      ...post,
      ...fields,
      poll: { ...poll, closed: true },
      image: {
        width: 16,
        height: 16,
        mime: 'image/png',
        revision: 'ab'.repeat(16),
        expires_at: poll.expires_at,
      },
    })
    expect(html).toContain('Show post')
    expect(html).toContain('aria-expanded="false"')
    expect(html).not.toContain(post.body)
    expect(html).not.toMatch(/Museum|4 voters|Show photo|\/media|75%|Sign in to vote/)
  }
})

test('current policy, author, deadline and poll kind control the available actions', () => {
  const { render, policy, time } = reader('bob')
  const html = render()
  expect(html.match(/type="checkbox"/g)).toHaveLength(3)
  expect(html.match(/aria-label="Your vote"/g)).toHaveLength(2)
  expect(html).toContain('Change vote')
  expect(html.match(/grow basis-40 max-w-full/g)).toHaveLength(3)
  expect(html).toMatch(/ml-auto[^>]*>.*?Your vote/)
  expect(html).not.toContain('Close poll')
  const single = render({ ...post, poll: { ...poll, multiple: false, choices: [] } })
  expect(single.match(/type="radio"/g)).toHaveLength(3)
  expect(single).not.toContain('4 voters')
  const allowed = policy.get()
  policy.set(null)
  expect(render()).toBe('')
  policy.set(allowed)
  time.advance(60000)
  expect(render()).toContain('Poll closed')
})

test('only the author can end a poll, and stale, guest or blocked requests never leave the session', async () => {
  const { account, source, render } = reader('alice')
  expect(render()).toContain('Close poll')
  const session = account.lifetime.sessionMark()
  let calls = 0
  account.api.call = async () => {
    calls++
    throw new Error('Unexpected network access')
  }
  const other = { ...post, user: user('carol'), author: 'carol' }
  await expect(updatePoll(account, source, other, session)).rejects.toThrow('author')
  await expect(updatePoll(account, source, post, session, [0, 0])).rejects.toThrow('valid')
  account.store.setState({ blocked: { carol: true } })
  await expect(updatePoll(account, source, other, session, [0])).rejects.toThrow('unavailable')
  account.store.setState({ guest: true })
  await expect(updatePoll(account, source, post, session)).rejects.toThrow('changed')
  account.store.setState({ guest: false })
  account.lifetime.endSession()
  await expect(updatePoll(account, source, post, session)).rejects.toThrow('changed')
  expect(calls).toBe(0)
})

test('ballots send only the post id and selected positions, and a late close is discarded', async () => {
  const { account, source } = reader('alice')
  const session = account.lifetime.sessionMark()
  answerOp(account.api, ops.profile_posts_poll_vote, args => {
    expect(args.path).toEqual({ id: 7 })
    expect(args.body).toEqual({ choices: [1, 2] })
    expect(args.signal).toBe(session)
    return { ...poll, choices: [1, 2] }
  })
  const result = await updatePoll(account, source, post, session, [1, 2])
  expect(result.choices).toEqual([1, 2])
  answerOp(account.api, ops.profile_posts_poll_close, args => {
    expect(args.path).toEqual({ id: 7 })
    account.lifetime.endSession()
    return { ...poll, closed: true }
  })
  await expect(updatePoll(account, source, post, session)).rejects.toThrow('changed')
})

test('the poll editor labels each option and supports multiple choices and timed results', () => {
  const { account } = reader('alice')
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PollEditor value={{ options: poll.options, expires_in: 86400 }} onChange={() => {}} />
    </AccountProvider>
  )
  expect(html).toContain('Poll option 1')
  expect(html).toContain('Remove option 3')
  expect(html).toContain('Allow multiple choices')
  expect(html).toContain('Show results')
  expect(html).toContain('repeat(auto-fit,minmax(min(100%,9rem),1fr))')
  expect(html).not.toContain('sm:flex-row')
  expect(html.match(/<select[^>]*\bw-full\b/g)).toHaveLength(2)
  expect(html).toContain('value="after_vote" selected=""')
  expect(html).toContain('Close after')
  expect(html).toContain('Remove poll')
})
