import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { NoticeRow, SocialNotices } from '../../components/profile_posts/interaction/notices'
import { ApiError } from '../api'
import { ops, type ProfilePostNotice } from '../api/gen'
import { AccountProvider } from '../client/react'
import { cell } from '../place/live'
import { markNoticesRead, readNotices } from '../profile_posts/notices'
import { feedReaders } from '../profile_posts/readers'
import type { FeedPermissions } from '../profile_posts/timeline'
import { user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const signal = new AbortController().signal
const notice = (id: number, patch: Partial<ProfilePostNotice> = {}): ProfilePostNotice => ({
  id,
  actor: user('bob'),
  kind: 'reply',
  post_author: 'bob',
  post_id: 12,
  created_at: 1234,
  read: false,
  ...patch,
})

function setup(origin?: string) {
  const account = testAccount('alice', origin)
  const permissions = cell<FeedPermissions | null>({
    profile_posts: true,
    social_feed: true,
    post_notices: true,
  } as FeedPermissions)
  const [reader] = feedReaders([account], () => permissions).get()
  return { account, reader, permissions }
}

test('marks exactly the selected account and visible ids, without advancing past new arrivals', async () => {
  const { account, reader } = setup()
  const other = setup('https://elsewhere.test')
  answerOp(account.api, ops.profile_posts_notices, args => {
    expect(args.query).toEqual({ before: 9, limit: 20, server: null })
    return {
      notices: [
        notice(9),
        notice(8),
        notice(7, { read: true }),
        notice(6, { post_author: 'carol' }),
        notice(5, { kind: 'follow', post_author: null, post_id: null }),
        notice(4, { kind: 'boost', post_author: 'alice' }),
        notice(3, { actor: user('alice'), post_author: 'alice' }),
        notice(2, { actor: user('eve'), post_author: 'eve' }),
      ],
      next_before: 2,
    }
  })
  const page = (await readNotices(reader, 9, signal))!
  expect(page.items.map(i => i.id)).toEqual([8, 7, 5, 4, 2])
  expect(page.next).toBe(2)
  const sent: number[][] = []
  answerOp(account.api, ops.profile_posts_notices_read, args => {
    sent.push(args.body.ids)
    return { ok: true }
  })
  expect(await markNoticesRead(other.reader, page)).toEqual([])
  account.store.setState({ blocked: { eve: true } })
  expect(await markNoticesRead(reader, page, 2)).toEqual([])
  expect(await markNoticesRead(reader, page, 7)).toEqual([])
  expect(await markNoticesRead(reader, page, 8)).toEqual([8])
  expect(await markNoticesRead(reader, page)).toEqual([8, 5, 4])
  expect(sent).toEqual([[8], [8, 5, 4]])
  account.lifetime.endSession()
  expect(await markNoticesRead(reader, page)).toEqual([])
  expect(sent).toHaveLength(2)
})

test('drops slow replies after a block, policy revocation, cancellation, or identity replacement', async () => {
  for (const change of ['block', 'policy', 'cancel', 'logout', 'streamer']) {
    const { account, reader, permissions } = setup()
    const wait = Promise.withResolvers<void>()
    const request = new AbortController()
    answerOp(account.api, ops.profile_posts_notices, async () => {
      await wait.promise
      return { notices: [notice(1)], next_before: null }
    })
    const result = readNotices(reader, null, request.signal)
    if (change === 'block') account.store.setState({ blocked: { bob: true } })
    if (change === 'policy') permissions.set(() => null)
    if (change === 'cancel') request.abort()
    if (change === 'logout') account.lifetime.endSession()
    if (change === 'streamer') account.store.setState({ streamer: true })
    wait.resolve()
    expect((await result)?.items ?? []).toEqual([])
  }
})

test('a refusal clears previous alerts and a revoked or guest account cannot send a request', async () => {
  const { account, reader, permissions } = setup()
  let calls = 0
  answerOp(account.api, ops.profile_posts_notices, () => {
    calls++
    throw new ApiError('Unavailable', 403)
  })
  expect(await readNotices(reader, null, signal)).toBeNull()
  permissions.set(p => ({ ...p!, post_notices: false }))
  expect(await readNotices(reader, null, signal)).toBeNull()
  account.store.setState({ guest: true, me: null })
  expect(
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <SocialNotices source={reader.source} close={() => {}} />
      </AccountProvider>
    )
  ).toBe('')
  expect(calls).toBe(1)
})

test('all activity types have labelled controls and no post preview, URL, ballot or concealed text', () => {
  const { account, reader } = setup()
  const actions = ['reply', 'favourite', 'boost', 'mention', 'follow', 'poll_closed'] as const
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <ol>
        {actions.map((kind, index) => {
          const item = {
            ...notice(index + 1, {
              kind,
              ...(kind === 'follow' ? { post_author: null, post_id: null } : {}),
              ...(kind === 'poll_closed' ? { actor: user('alice'), post_author: 'alice' } : {}),
            }),
            body: 'secret body',
            voter: 'other voter',
            content_warning: 'hidden title',
            media: 'private.jpg',
          }
          return (
            <NoticeRow
              key={kind}
              item={item}
              source={reader.source}
              open={() => {}}
              mark={() => {}}
              busy={false}
            />
          )
        })}
      </ol>
    </AccountProvider>
  )
  for (const label of [
    'replied to your post',
    'favourited your post',
    'boosted your post',
    'mentioned you',
    'followed you',
    'Your poll',
    'has closed',
    'View reply',
    'Unread',
  ])
    expect(html).toContain(label)
  expect(html.match(/>Mark read</g)).toHaveLength(6)
  expect(html.match(/aria-expanded="false"/g)).toHaveLength(5)
  expect(html.match(/<time /g)).toHaveLength(6)
  for (const privateText of [
    'secret body',
    'other voter',
    'hidden title',
    'private.jpg',
    'href=',
    '<video',
    '<audio',
  ])
    expect(html).not.toContain(privateText)
})
