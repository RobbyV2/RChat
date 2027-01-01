import { expect, test } from 'bun:test'
import 'fake-indexeddb/auto'
import { ops, type ForumConfig, type PostPage, type PostSummary } from '../api/gen'
import { appendPosts, hostedFilters, postChoices, selectedType } from '../forum/hosted'
import { forumEntries, savedThread } from '../offline/forum'
import { eraseDownloads, openDownloads } from '../platform/web_downloads'
import type { OfflineOwner } from '../platform/offline_store'
import { renderToStaticMarkup } from 'react-dom/server'
import HostedThreadPanel, { HostedPostPanel } from '../../components/forum/hosted_thread'
import { HostedFollow, HostedPostEditor, HostedVote } from '../../components/forum/hosted_controls'
import { HostedSettings } from '../../components/forum/hosted_settings'
import { HostedForumView } from '../../components/forum/hosted_view'
import { AccountProvider } from '../client/react'
import { testAccount } from './test_account'
import { msg, serverDetail, textChannel, user } from './fixtures'

const config = {
  version: 1,
  default_reaction: null,
  require_tag: true,
  types: [{ type: 'question' }, { type: 'announcement' }],
  tags: [
    { id: 1, name: 'Question', emoji: null, color: null, moderated: false, position: 0 },
    { id: 2, name: 'Staff', emoji: null, color: null, moderated: true, position: 1 },
  ],
} satisfies ForumConfig

const post = (id: number): PostSummary => ({
  id,
  channel_id: 1,
  author: 'writer',
  title: 'Opening hours',
  type: 'question',
  created_at: 100,
  last_activity_at: 200,
  reply_count: 4,
  ups: 0,
  downs: 0,
  score: 0,
  tags: [1],
  closed: false,
  locked: false,
  archived: false,
  pinned: null,
  faq: null,
  faq_question: null,
  following: null,
  mine: null,
  new: null,
  unread: null,
  wiki: false,
  solved: false,
  answer_id: null,
  op_deleted: false,
})

const page = (values: Partial<PostPage>): PostPage => ({
  pinned: [],
  posts: [],
  next_cursor: null,
  moderator: false,
  can_post: true,
  ...values,
})

test('older forum pages remain readable without granting posting or moderation', () => {
  const legacy = { pinned: [], posts: [post(5)], next_cursor: null }
  const parsed = ops.forum_posts_list.ok!.parse(legacy)
  expect(parsed).toEqual({ ok: true, value: legacy })
  if (!parsed.ok) return
  expect(postChoices(config, parsed.value)).toEqual({
    canPost: false,
    tags: [config.tags[0]],
    types: [config.types[0]],
  })
})

test('a later page does not duplicate pins or a post whose activity changed', () => {
  const first = page({
    pinned: [{ ...post(10), pinned: 0 }],
    posts: [post(8), post(7)],
    next_cursor: 'first',
  })
  const next = page({ posts: [post(10), { ...post(7), reply_count: 5 }, post(6)], can_post: false })
  const combined = appendPosts(first, next)
  expect(combined.pinned).toEqual(first.pinned)
  expect(combined.posts.map(p => p.id)).toEqual([8, 7, 6])
  expect(combined.posts[1].reply_count).toBe(5)
  expect(combined.next_cursor).toBeNull()
  expect(combined.can_post).toBe(false)
})

test('the composer only offers post types and tags allowed by the live forum roles', () => {
  expect(postChoices(config, page({}))).toEqual({
    canPost: true,
    tags: [config.tags[0]],
    types: [config.types[0]],
  })
  expect(postChoices(config, page({ moderator: true }))).toEqual({
    canPost: true,
    tags: config.tags,
    types: config.types,
  })
  expect(postChoices(config, page({ can_post: false })).canPost).toBe(false)
  expect(postChoices({ ...config, tags: [config.tags[1]] }, page({})).canPost).toBe(false)
  expect(postChoices({ ...config, types: [{ type: 'announcement' }] }, page({})).canPost).toBe(
    false
  )
})

test('hosted lists drop missing filters and use a template available to the current role', () => {
  const board = {
    ...config,
    default_type: 'announcement',
    types: [
      { type: 'question', template: 'What did you try?' },
      { type: 'announcement', template: 'Staff update' },
    ],
  }
  expect(hostedFilters(board, 'top', 'discussion', 7)).toMatchObject({
    order: 'activity',
    type: '',
    tag: null,
  })
  expect(hostedFilters(board, 'new', 'question', 1)).toMatchObject({
    order: 'new',
    type: 'question',
    tag: 1,
  })
  const member = postChoices(board, page({}))
  const moderator = postChoices(board, page({ moderator: true }))
  expect(selectedType(member.types, '', board.default_type)?.template).toBe('What did you try?')
  expect(selectedType(moderator.types, '', board.default_type)?.template).toBe('Staff update')
  expect(selectedType(moderator.types, 'question', board.default_type)).toEqual(board.types[0])
})

test('a downloaded thread opens at its answer across pages after restart and never duplicates it', async () => {
  const owner: OfflineOwner = {
    username: 'reader',
    shared: false,
    instance: 'test',
    device: 'home',
    origin: 'https://example.test',
    signal: new AbortController().signal,
  }
  const target = { scope: 'c:1', server: 'test', label: 'Help', sensitive: false } as const
  let store = await openDownloads(owner)
  const reply = (id: number) => msg(id, { thread_root_id: 1 })
  const root = {
    id: 1,
    post: { ...post(1), solved: true, answer_id: 2 },
    faq_question: null,
    vote: null,
    follow: null,
  }
  try {
    const empty = await store.start(target, 1, 0, null)
    const partial = await store.append(
      empty,
      [reply(2), reply(3), reply(4), reply(5)],
      2,
      2,
      [],
      undefined,
      undefined,
      { config, entries: [] }
    )
    await store.append(partial, [msg(1)], null, 3, [], undefined, undefined, {
      config,
      entries: [root],
    })
    store.close()
    store = await openDownloads(owner)
    const copy = (await store.get(target.scope))!
    const read = (before?: number) => store.scan(copy, { post: 1, before })
    const first = await savedThread(read, 1, 1)
    expect(first?.messages.map(m => m.id)).toEqual([1, 2, 5])
    expect(first?.more).toBe(true)
    const last = await savedThread(read, 1, 3)
    expect(last?.messages.map(m => m.id)).toEqual([1, 2, 3, 4, 5])
    expect(last?.more).toBe(false)
    expect(() => forumEntries('c:9', [msg(1)], [root])).toThrow()
    expect(() => forumEntries('c:1', [msg(1)], [{ ...root, vote: 0 }])).toThrow()
    const removed = (await store.change(copy, [2, 3], () => null, true))!
    store.close()
    store = await openDownloads(owner)
    const reopened = (await store.get(removed.scope))!
    const refreshed = await savedThread(before => store.scan(reopened, { post: 1, before }), 1, 1)
    expect(refreshed?.messages.map(m => m.id)).toEqual([1, 5])
    expect(refreshed?.messages[0].offlineForum?.post).toMatchObject({
      solved: false,
      answer_id: null,
      reply_count: 2,
    })
  } finally {
    store.close()
    await eraseDownloads(owner)
  }
})

test('the hosted thread wrapper keeps normal replies and exposes actions to the author and moderators only', () => {
  const account = testAccount('reader')
  const opening = msg(5, { author: user('writer'), content: 'When do we open?', reply_count: 2 })
  account.store.setState({
    view: { kind: 'channel', server: 'test', channelId: 1 },
    servers: { test: serverDetail('test', { channels: [{ ...textChannel(1), kind: 'forum' }] }) },
    panel: { kind: 'thread', root: opening },
    messages: {
      t5: [
        msg(6, { content: 'On Monday', thread_root_id: 5 }),
        msg(7, { content: 'On Tuesday', thread_root_id: 5 }),
      ],
    },
  })
  Object.assign(account.store.getInitialState(), account.store.getState())
  const question = { ...post(5), solved: true, answer_id: 6, locked: true }
  const render = (p: PostSummary, moderator: boolean | undefined) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <HostedPostPanel current={{ post: p, moderator }} busy={false} error="" change={() => {}} />
      </AccountProvider>
    )
  const base = renderToStaticMarkup(
    <AccountProvider session={account}>
      <HostedThreadPanel />
    </AccountProvider>
  )
  expect(base).toContain('When do we open?')
  expect(base).toContain('On Monday')
  expect(base).toContain('On Tuesday')
  const reader = render(question, false)
  expect(reader).toContain('Opening hours')
  expect(reader).toContain('This post is locked.')
  expect(reader).toContain('View accepted answer')
  expect(reader.match(/Accepted answer/g)).toHaveLength(1)
  expect(reader).not.toContain('Clear answer')
  expect(reader).not.toContain('Replace accepted answer')
  expect(reader).not.toContain('Unlock')
  const author = render({ ...question, author: 'reader' }, false)
  const legacy = render({ ...question, author: 'reader' }, undefined)
  expect(legacy).toContain('Archive')
  expect(legacy).not.toContain('Clear answer')
  expect(legacy).not.toContain('Replace accepted answer')
  expect(author).toContain('Clear answer')
  expect(author).toContain('Replace accepted answer')
  expect(author).not.toContain('Unlock')
  const mod = render(question, true)
  expect(mod).toContain('Unlock')
  expect(mod).toContain('Replace accepted answer')
  expect(mod).not.toContain('This post is locked.')
  expect(render(post(5), true)).toContain('Accept answer')
  expect(render({ ...post(5), type: 'discussion' }, true)).not.toContain('Accept answer')
})

test('the post follow menu distinguishes no follow from all replies and mentions', () => {
  const account = testAccount('reader')
  for (const [level, label] of [
    [null, 'Not following'],
    ['all', 'All replies'],
    ['mentions', 'Mentions only'],
  ] as const) {
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <HostedFollow scope="t5" post={{ ...post(5), following: level }} />
      </AccountProvider>
    )
    expect(html).toContain(`<option value="${level ?? ''}" selected="">${label}</option>`)
  }
})

test('hosted vote buttons show personal choices only and deny self, guest and read-only actions', () => {
  const account = testAccount('reader')
  const render = (
    mode: 'off' | 'up' | 'updown',
    own = false,
    canVote = true,
    mine: number | null = 1
  ) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <HostedVote
          mode={mode}
          tally={{ id: 42, mine, ups: 5, downs: 3 }}
          own={own}
          canVote={canVote}
        />
      </AccountProvider>
    )
  expect(render('off')).toBe('')
  const enabled = render('updown')
  expect(enabled).toContain('Score 2')
  expect(enabled).toContain('Upvote')
  expect(enabled).toContain('Downvote')
  expect(enabled).toContain('aria-pressed="true"')
  expect(enabled).not.toContain('reader')
  expect(render('up')).toContain('Score 5')
  expect(render('up')).not.toContain('Downvote')
  expect(render('updown', true)).not.toContain('Upvote')
  expect(render('updown', false, false)).not.toContain('Upvote')
  expect(render('updown', false, true, null)).not.toContain('Upvote')
  Object.assign(account.store.getInitialState(), { guest: true })
  expect(render('updown')).not.toContain('Upvote')
})

test('forum filters use the pane width and preserve space for both search fields', () => {
  const html = renderToStaticMarkup(
    <AccountProvider session={testAccount('reader')}>
      <HostedForumView server="test" channelId={1} />
    </AccountProvider>
  )
  expect(html).toMatch(/<div[^>]*auto-fit[^>]*items-end[^>]*><label[^>]*><span[^>]*>Layout/)
  const searches = html.match(/<input[^>]*type="search"[^>]*>/g) ?? []
  expect(searches).toHaveLength(2)
  expect(searches[0]).toContain('aria-label="Search this forum"')
  expect(searches[1]).toContain('aria-label="Filter by author"')
  for (const input of searches) expect(input).toContain('basis-48')
})

test('hosted post editing retains existing moderated tags and keeps ordering controls for moderators', () => {
  const account = testAccount('writer')
  const render = (moderator: boolean, tags: number[]) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <HostedPostEditor
          post={{ ...post(5), tags }}
          config={config}
          moderator={moderator}
          busy={false}
          change={() => {}}
        />
      </AccountProvider>
    )
  const writer = render(false, [1])
  expect(writer).not.toContain('Staff')
  expect(writer).not.toContain('FAQ position')
  expect(writer).not.toContain('Reply slow mode')
  expect(writer).not.toContain('Announcement')
  const selected = render(false, [1, 2])
  expect(selected).toContain('Staff')
  expect(/<button[^>]*disabled[^>]*>[^<]*Staff/.test(selected)).toBe(true)
  const moderator = render(true, [1])
  expect(moderator).toContain('Staff')
  expect(moderator).toContain('FAQ position')
  expect(moderator).toContain('Pin position')
  expect(
    moderator.match(
      /<div[^>]*flex-wrap[^>]*items-end[^>]*><label[^>]*><span[^>]*>(?:Pin|FAQ) position/g
    )
  ).toHaveLength(2)
  expect(moderator).toContain('Reply slow mode')
  expect(moderator).toContain('Announcement')
})

test('hosted settings offer the real posting roles and explain vote privacy for the hosted server', () => {
  const account = testAccount('manager')
  const server = serverDetail('test')
  account.store.setState({ servers: { test: server } })
  Object.assign(account.store.getInitialState(), account.store.getState())
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <HostedSettings
        server="test"
        id={1}
        config={{ ...config, posting: 'roles', votes: 'updown' }}
        refresh={async () => {}}
        close={() => {}}
      />
    </AccountProvider>
  )
  expect(html).toContain('Forum settings')
  expect(html).toContain('Additional forum moderators')
  expect(html).toContain('Only moderators can apply this tag')
  expect(html).toContain('The instance operator can identify voters.')
  expect(html).not.toContain('Peers can see who cast each vote')
})
