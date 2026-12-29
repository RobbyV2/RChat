import { expect, test } from 'bun:test'
import type { ReactNode } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { AccountActions, Write } from '../../components/activitypub/actions'
import {
  ActivityPubConnections,
  ActivityPubFeed,
  FederatedSections,
} from '../../components/activitypub/feed'
import { FederatedPost, YourInteraction } from '../../components/activitypub/posts'
import { activityPub } from '../activitypub/client'
import {
  changedAccount,
  checkedPage,
  originalLink,
  parseHandle,
  permissions,
  textIssue,
} from '../activitypub/model'
import type { ApAccount, ApInteraction, ApPost } from '../api/gen'
import { ops } from '../asks'
import { AccountProvider } from '../client/react'
import { socialAccess } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { testAccount } from './test_account'

const policy = {
  profile_posts: true,
  social_feed: true,
  public_posts: true,
  activitypub: true,
  activitypub_receive: true,
  activitypub_publish: true,
  post_follows: true,
  post_favorites: true,
  post_boosts: true,
  post_replies: true,
}
const actor: ApAccount = {
  id: 'https://garden.test:8443/users/270',
  host: 'garden.test:8443',
  username: 'fern',
  name: 'Fern',
  following: 'none',
  muted: false,
  blocked: false,
}
const booster: ApAccount = {
  ...actor,
  id: 'https://hill.test/a/bob',
  host: 'hill.test',
  username: 'bob',
  name: 'Bob',
  following: 'accepted',
}
const post: ApPost = {
  id: 'https://garden.test:8443/objects/7',
  url: 'https://garden.test:8443/@fern/831',
  activity: 'https://hill.test/activities/15',
  author: actor,
  announced_by: booster,
  published_at: 1700000000,
  body: '<img src="https://images.test/a"> <script>one</script>',
  reply_to: 'https://garden.test:8443/objects/6',
  liked: false,
  announced: false,
}
const reply: ApInteraction = {
  actor: actor.id,
  post: post.id,
  id: 'https://home.test/ap/posts/17',
  kind: 'reply',
  created_at: post.published_at + 1,
}

function setup(over: Partial<typeof policy> = {}) {
  const account = testAccount('alice', 'https://home.test')
  const calls: { op: unknown; body?: unknown; query?: unknown; signal: AbortSignal }[] = []
  const responses: unknown[] = []
  account.api.call = (async (op: unknown, args: { signal: AbortSignal }) => {
    calls.push({ op, ...args })
    if (!responses.length) throw new Error('Unexpected request')
    return responses.shift()
  }) as typeof account.api.call
  let current = true
  const client = activityPub(account, permissions({ ...policy, ...over }), () => current)
  const show = (content: ReactNode) =>
    renderToStaticMarkup(<AccountProvider session={account}>{content}</AccountProvider>)
  return {
    account,
    calls,
    client,
    responses,
    show,
    stop: new AbortController(),
    invalidate: () => {
      current = false
    },
  }
}

test('discovery accepts one complete remote handle, preserving its port and checking the result', async () => {
  const { calls, client, responses, stop } = setup()
  const find = (address: string) => client.discover(address, stop.signal)
  expect(parseHandle(' @fern@GARDEN.TEST:8443 ')).toBe('fern@garden.test:8443')
  expect(parseHandle('fern+bot@garden.test')).toBe('fern+bot@garden.test')
  for (const bad of [
    '@fern',
    '@@fern@garden.test',
    'name@user@garden.test',
    'https://garden.test/@fern',
    'fern@garden.test/other',
    'a@127.0.0.1',
    'a@localhost:123',
    'a@home.test',
    'a@garden.test:65536',
    'f e@garden.test',
    'a'.repeat(129) + '@garden.test',
  ])
    await expect(find(bad)).rejects.toThrow()
  expect(calls).toHaveLength(0)
  responses.push(actor, booster)
  expect(await find('@fern@GARDEN.TEST:8443')).toEqual(actor)
  expect(calls[0].op).toBe(ops.activitypub_discover)
  expect(calls[0].body).toEqual({ handle: 'fern@garden.test:8443' })
  await expect(find('fern@garden.test:8443')).rejects.toThrow('different account')
})

test('only the selected visible identities contribute to each bounded page of public posts', async () => {
  const { calls, client, responses, stop } = setup()
  const hidden = { ...post, activity: 'two', announced_by: { ...booster, muted: true } }
  const blocked = { ...post, activity: 'three', author: { ...actor, blocked: true } }
  const pending = { ...post, activity: 'four', announced_by: { ...booster, following: 'pending' } }
  responses.push({ posts: [post, hidden, blocked, pending], next: 'opaque/next' }, { posts: [] })
  expect(await client.posts(null, stop.signal)).toEqual({ items: [post], next: 'opaque/next' })
  expect(await client.posts('opaque/next', stop.signal)).toEqual({ items: [], next: null })
  expect(calls[1].op).toBe(ops.activitypub_feed)
  expect(calls[1].query).toEqual({ cursor: 'opaque/next', limit: 20 })
  expect(changedAccount([post], { ...booster, following: 'none' })).toEqual([])
  expect(changedAccount([post], { ...actor, muted: true })).toEqual([])
  expect(changedAccount([post], { ...actor, following: 'accepted' })[0].author.following).toBe(
    'accepted'
  )
  expect(() => checkedPage([post, post], null, null, p => p.activity)).toThrow()
  expect(() => checkedPage([post], 'loop', 'loop', p => p.activity)).toThrow()
  expect(() =>
    checkedPage(
      Array.from({ length: 21 }, (_, i) => String(i)),
      null,
      null,
      x => x
    )
  ).toThrow()
})

test('follows, reactions, reports and public replies use actor or object IDs, never display URLs', async () => {
  const { client, calls, responses } = setup()
  const ok = { ok: true }
  responses.push({ ...actor, following: 'pending' }, actor, ok, ok, ok, ok, ok)
  const pending = await client.follow(actor, true)
  expect(pending.following).toBe('pending')
  await client.follow(pending, false)
  await client.react(post.id, 'like', true)
  await client.react(post.id, 'announce', true)
  await client.reply(post, '  Great!  ')
  await client.report(post, '  spam  ')
  await client.report(booster, 'impersonation')
  expect(calls.map(c => c.body)).toEqual([
    { actor: actor.id, follow: true },
    { actor: actor.id, follow: false },
    { post: post.id, kind: 'like', active: true },
    { post: post.id, kind: 'announce', active: true },
    { post: post.id, body: 'Great!', publish: true },
    { actor: actor.id, post: post.id, note: 'spam' },
    { actor: booster.id, note: 'impersonation' },
  ])
  expect(calls[4].op).toBe(ops.activitypub_reply)
  expect(calls[5].op).toBe(ops.activitypub_report)
  expect(textIssue('🐦'.repeat(500))).toBeNull()
  await expect(client.reply(post, '🐦'.repeat(501))).rejects.toThrow('500')
  await expect(client.report(post, '  ')).rejects.toThrow()
  expect(calls).toHaveLength(7)
})

test('opt-out keeps management, local moderation and withdrawal without a feed lookup', async () => {
  const { client, calls, responses, stop } = setup({ activitypub: false, profile_posts: false })
  await expect(client.posts(null, stop.signal)).rejects.toThrow()
  await expect(client.discover('fern@garden.test', stop.signal)).rejects.toThrow()
  await expect(client.follow(actor, true)).rejects.toThrow()
  await expect(client.react(post.id, 'like', true)).rejects.toThrow()
  await expect(client.react(post.id, 'announce', true)).rejects.toThrow()
  await expect(client.reply(post, 'public')).rejects.toThrow()
  expect(calls).toHaveLength(0)
  const blocked = { ...actor, blocked: true }
  const ok = { ok: true }
  responses.push(
    { accounts: [booster] },
    { interactions: [reply] },
    { ...booster, following: 'none' },
    { ...actor, muted: true },
    blocked,
    actor,
    ok,
    ok,
    ok
  )
  expect((await client.accounts(null, stop.signal)).items).toEqual([booster])
  expect((await client.interactions(null, stop.signal)).items).toEqual([reply])
  await client.follow(booster, false)
  await client.moderate(actor, 'mute', true)
  await client.moderate(actor, 'block', true)
  expect((await client.moderate(blocked, 'block', false)).following).toBe('none')
  await client.withdraw({ ...reply, kind: 'like' })
  await client.withdraw({ ...reply, kind: 'announce' })
  await client.withdraw(reply)
  expect(calls.slice(2).map(c => c.body)).toEqual([
    { actor: booster.id, follow: false },
    { actor: actor.id, kind: 'mute', active: true },
    { actor: actor.id, kind: 'block', active: true },
    { actor: actor.id, kind: 'block', active: false },
    { post: post.id, kind: 'like', active: false },
    { post: post.id, kind: 'announce', active: false },
    { id: reply.id },
  ])
  expect(calls[8].op).toBe(ops.activitypub_remove_reply)
})

test('late replies cannot cross a policy change, a cancelled view or an ended login', async () => {
  const a = setup()
  const pending = Promise.withResolvers<ApAccount>()
  a.responses.push(pending.promise)
  const change = a.client.follow(actor, true)
  a.invalidate()
  pending.resolve(actor)
  await expect(change).rejects.toThrow()
  expect(a.client.revision.get()).toBe(0)
  await expect(a.client.follow(actor, true)).rejects.toThrow()
  expect(a.calls).toHaveLength(1)
  const b = setup()
  b.responses.push({ posts: [post] }, { accounts: [actor] })
  const old = b.client.posts(null, b.stop.signal)
  b.stop.abort()
  await expect(old).rejects.toThrow()
  const read = b.client.accounts(null, new AbortController().signal)
  b.account.lifetime.endSession()
  expect(b.calls[1].signal.aborted).toBe(true)
  await expect(read).rejects.toThrow()
  expect(b.client.current()).toBe(false)
})

test('refused changes and responses for the wrong actor never confirm local updates', async () => {
  const { client, responses } = setup()
  responses.push({ ok: false }, booster)
  await expect(client.react(post.id, 'like', true)).rejects.toThrow('could not save')
  await expect(client.moderate(actor, 'mute', true)).rejects.toThrow('different account')
  expect(client.revision.get()).toBe(0)
  expect(textIssue('One\nTwo\tThree')).toBeNull()
  expect(textIssue('One\u0001Two')).not.toBeNull()
})

test('the settings embed only manages connections and withdrawals regardless of publication consent', () => {
  const { show, account } = setup()
  account.store.getInitialState().token = Secret.of('fixture')
  const access = socialAccess(account)
  const previous = access.get
  try {
    for (const enabled of [true, false]) {
      const value = { ...policy, activitypub: enabled }
      Object.assign(access, { get: () => value })
      const html = show(<ActivityPubConnections />)
      expect(html).toContain('Managed accounts')
      expect(html).toContain('Your activity')
      expect(html).not.toContain('Latest posts')
      expect(html).not.toContain('Posts and feeds')
      expect(html).not.toContain('ActivityPub address')
      expect(show(<ActivityPubFeed />).includes('Latest posts')).toBe(enabled)
    }
  } finally {
    access.get = previous
  }
})

test('account lookup can wrap Find before squeezing the address field', () => {
  const { client, show } = setup({ post_follows: false })
  const html = show(<FederatedSections client={client} />)
  expect(html).toMatch(
    /flex-wrap[^>]*><label[^>]*max-w-full grow basis-\d+[^>]*><span[^>]*>ActivityPub address/
  )
  expect(html).toMatch(/<input[^>]*dir="ltr"/)
  expect(html.match(/role="tab"[^>]*max-w-full grow/g)).toHaveLength(2)
  expect(html).toContain('placeholder="@name@server.example"')
  expect(html).toContain('>Find</button>')
})

test('untrusted posts remain inert, with original author and booster identities and explicit public replies', () => {
  const { show, client } = setup()
  const markup = show(
    <FederatedPost client={client} post={post} update={() => {}} reacted={() => {}} />
  )
  expect(markup).toContain('Boosted by')
  expect(markup).toContain('@bob@hill.test')
  expect(markup).toContain('@fern@garden.test:8443')
  expect(markup).toContain('&lt;script&gt;')
  expect(markup).not.toMatch(/<script|<img|<iframe|href=|src="https:/)
  expect(markup).toContain('Open original post')
  expect(markup).toContain('Report post')
  expect(markup).toMatch(/<footer[^>]*flex-wrap/)
  expect(markup.match(/>Reply</g)).toHaveLength(1)
  expect(markup).toContain('In reply to another post')
  expect(markup).toContain('Manage author')
  for (const url of [
    'javascript:void(0)',
    'https://elsewhere.test/',
    'https://u@garden.test:8443/',
    'http://garden.test:8443/',
  ])
    expect(originalLink({ ...post, url })).toBeNull()
  expect(originalLink(post)).toBe(post.url)
  const composer = show(<Write client={client} action={{ reply: post }} close={() => {}} />)
  expect(composer).toContain('Reply publicly')
  expect(composer).toContain('Anyone can read')
  expect(composer).toContain('0 / 500 characters')
  expect(composer).toMatch(
    /<textarea[^>]*dir="auto"[^>]*aria-describedby="([^"]+)"[^>]*><\/textarea><\/label><p id="\1"/
  )
  const report = show(<Write client={client} action={{ report: post }} close={() => {}} />)
  expect(report).toContain('Only moderators')
  expect(report).not.toContain('Reply publicly')
})

test('disabled and read-only views retain undo controls without offering new publication', () => {
  const { client, show, account } = setup({ activitypub_publish: false })
  expect(client.can.feed).toBe(true)
  expect(client.can.follow).toBe(false)
  const actions = show(
    <AccountActions client={client} actor={{ ...actor, following: 'pending' }} update={() => {}} />
  )
  expect(actions).toContain('Cancel request')
  expect(actions).toContain('Request pending')
  expect(actions).toContain('class="action-grid" role="group" aria-label="Account actions"')
  const card = show(
    <FederatedPost
      client={client}
      post={{ ...post, liked: true }}
      update={() => {}}
      reacted={() => {}}
    />
  )
  expect(card).toContain('Undo like')
  expect(card).not.toContain('>Boost<')
  expect(card).not.toContain('>Reply</button>')
  const disabled = setup({ activitypub_receive: false })
  const tabs = disabled.show(<FederatedSections client={disabled.client} />)
  expect(tabs).toContain('Your activity')
  expect(tabs).toContain('Managed accounts')
  expect(tabs).not.toContain('ActivityPub address')
  const withdrawal = disabled.show(
    <YourInteraction item={reply} client={disabled.client} remove={() => {}} />
  )
  expect(withdrawal).toContain('Withdraw reply')
  expect(withdrawal).not.toContain('href=')
  expect(withdrawal).not.toContain(reply.id)
  account.store.getInitialState().guest = true
  expect(show(<ActivityPubFeed />)).toBe('')
})
