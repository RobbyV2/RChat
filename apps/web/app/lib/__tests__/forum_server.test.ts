import { expect, test } from 'bun:test'
import { rejects } from 'node:assert/strict'
import { FORUMS_ENABLED, defaultForum, type ForumOptions } from '../forum/rules'
import { P } from '../p2p/state'
import {
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  restart,
  stopMember,
  type Member,
} from './p2p_server_net'

if (!FORUMS_ENABLED) {
  test('a client without forums cannot create one', async () => {
    const owner = await makeMember(new Hub(), 'Alice', new ManualClock())
    const room = await owner.servers.create('Readers')
    await rejects(async () => owner.servers.addChannel(room, 'Questions', { kind: 'forum' }))
    expect(owner.servers.views.view(room)?.channels.some(c => c.kind === 'forum')).toBe(false)
  })
} else {
  test('a peer reopens signed forum state, FAQ, replies and votes with no network', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const owner = await makeMember(hub, 'Owner', clock)
    const member = await makeMember(hub, 'Reader', clock)
    const room = await owner.servers.create('Offline')
    await joinWithCode(clock, owner, room, member)
    const ch = await owner.servers.addChannel(room, 'Help', { kind: 'forum' })
    const tags = [{ id: 'AAAAAAAAAAA', name: 'Hours', pos: 0 }]
    const config: ForumOptions = {
      ...defaultForum,
      tags,
      votes: 'up',
      types: ['question'],
      default_type: 'question',
    }
    await owner.servers.forums.saveForum(room, ch, defaultForum, config, () => true)
    const id = await owner.servers.messages.send(room, {
      ch,
      body: 'Where can I read the schedule?',
      forum: { title: 'Schedule', ptype: 'question', tags: [tags[0].id] },
    })
    const root = async (m: Member) => (await m.servers.loadThread(room, id))?.root
    await pump(clock, async () => !!(await root(member))?.forum, 'reader has the opening post')
    const reply = await member.servers.messages.send(room, { ch, thread: id, body: 'On the door' })
    await member.servers.forums.applyForumAction(
      room,
      ch,
      id,
      { kind: 'vote', value: 1 },
      () => true
    )
    await pump(clock, async () => (await root(owner))?.replies === 1, 'the reply arrived')
    for (const change of [
      { field: 'faq', value: 0 },
      { field: 'answer', value: reply },
      { field: 'title', value: 'Opening times' },
      { field: 'locked', value: true },
    ] as const) {
      await owner.servers.forums.applyForumAction(
        room,
        ch,
        id,
        { kind: 'change', change },
        () => true
      )
    }
    await pump(
      clock,
      async () => (await root(member))?.forum?.post?.state.locked === true,
      'reader has the state changes'
    )
    stopMember(owner)
    stopMember(member)
    const again = await restart(new Hub(), member, clock)
    const thread = await again.servers.loadThread(room, id)
    expect(
      again.servers.views.view(room)?.channels.find(c => c.id === ch)?.forum?.options.tags
    ).toEqual(tags)
    expect(thread?.root?.forum?.post?.state).toMatchObject({
      faq: 0,
      answer: reply,
      title: 'Opening times',
      locked: true,
      tags: [tags[0].id],
    })
    expect(thread?.root?.forum?.votes.mine).toBe(1)
    expect(thread?.messages.map(m => m.body)).toEqual(['On the door'])
  }, 60_000)

  test('peers sign forum settings, reject stale editors and honor posting restrictions', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const owner = await makeMember(hub, 'Alice', clock)
    const bob = await makeMember(hub, 'Bob', clock)
    const room = await owner.servers.create('Readers')
    await joinWithCode(clock, owner, room, bob)
    const ch = await owner.servers.addChannel(room, 'Questions', { kind: 'forum' })
    const view = (m: Member) => m.servers.views.view(room)?.channels.find(c => c.id === ch)?.forum
    const live = () => true
    const next: ForumOptions = {
      ...defaultForum,
      posting: 'moderators',
      guidelines: '🟩'.repeat(2000),
      types: ['question'],
      default_type: 'question',
      votes: 'up',
    }
    const save = (m: Member, previous: ForumOptions, value: ForumOptions, current = live) =>
      m.servers.forums.saveForum(room, ch, previous, value, current)
    expect(view(owner)?.manage).toBe(true)
    await pump(clock, () => !!view(bob), 'forum reaches Bob')
    expect(view(bob)?.manage).toBe(false)
    await rejects(save(bob, defaultForum, next), /Forum not found/)
    await rejects(
      save(owner, defaultForum, next, () => false),
      /Forum not found/
    )
    expect(view(owner)?.options).toEqual(defaultForum)
    expect(await save(owner, defaultForum, next)).toBeGreaterThan(2)
    expect(view(owner)?.options).toEqual(next)
    await rejects(save(owner, defaultForum, defaultForum), /settings changed/)
    expect(await save(owner, next, next)).toBe(0)
    await pump(clock, () => view(bob)?.options.guidelines === next.guidelines, 'signed settings')
    expect(view(bob)?.options).toEqual(next)
    const post = {
      ch,
      body: 'Can someone explain?',
      forum: { ptype: 'question', title: 'Opening hours', tags: [] } as const,
    }
    await rejects(bob.servers.messages.send(room, post), /Only moderators/)
    const id = await owner.servers.messages.send(room, post)
    const read = async (m: Member) =>
      (await m.servers.loadChannel(room, ch, { limit: 20 })).messages.find(x => x.id === id)?.forum
    await pump(clock, async () => !!(await read(bob))?.post, 'forum post')
    expect((await read(bob))?.post?.state.title).toBe(post.forum.title)
    await bob.servers.forums.applyForumAction(room, ch, id, { kind: 'vote', value: 1 }, live)
    await pump(clock, async () => (await read(owner))?.votes.ups === 1, 'forum vote')

    const role = await owner.servers.roles.createRole(room, {
      name: 'Forum editor',
      color: 0x2e7d32,
      bits: P.ManageChannels,
    })
    await owner.servers.roles.assignRole(room, bob.node.ik, role)
    await pump(clock, () => !!view(bob)?.manage, 'editor granted')
    const before = view(bob)!.options
    await owner.servers.roles.revokeRole(room, bob.node.ik, role)
    await pump(clock, () => view(bob)?.manage === false, 'editor revoked')
    await rejects(save(bob, before, defaultForum), /Forum not found/)
    expect(view(bob)?.options).toEqual(next)
  }, 60_000)

  test('two clients converge when a post vote and moderation state cross in flight', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const owner = await makeMember(hub, 'Owner', clock)
    const bob = await makeMember(hub, 'Bob', clock)
    const room = await owner.servers.create('Convergence')
    await joinWithCode(clock, owner, room, bob)
    const ch = await owner.servers.addChannel(room, 'Questions', { kind: 'forum' })
    await pump(
      clock,
      () => !!bob.servers.views.view(room)?.channels.find(c => c.id === ch),
      'forum reaches Bob'
    )
    const voting = { ...defaultForum, votes: 'up' as const }
    await owner.servers.forums.saveForum(room, ch, defaultForum, voting, () => true)
    await pump(
      clock,
      () =>
        bob.servers.views.view(room)?.channels.find(c => c.id === ch)?.forum?.options.votes ===
        'up',
      'forum voting reaches Bob'
    )
    const id = await owner.servers.messages.send(room, {
      ch,
      body: 'Please pin this answer',
      forum: { ptype: 'discussion', title: 'Convergence post', tags: [] } as const,
    })
    const read = async (member: Member) =>
      (await member.servers.loadChannel(room, ch, { limit: 20 })).messages.find(x => x.id === id)
    await pump(clock, async () => !!(await read(bob))?.forum?.post, 'forum post reaches Bob')
    await Promise.all([
      bob.servers.forums.applyForumAction(room, ch, id, { kind: 'vote', value: 1 }, () => true),
      owner.servers.forums.applyForumAction(
        room,
        ch,
        id,
        { kind: 'change', change: { field: 'pin', value: 0 } },
        () => true
      ),
    ])
    await pump(
      clock,
      async () => {
        const [a, b] = await Promise.all([read(owner), read(bob)])
        return (
          a?.forum?.votes.ups === 1 &&
          b?.forum?.votes.ups === 1 &&
          a?.forum?.post?.state.pin === 0 &&
          b?.forum?.post?.state.pin === 0
        )
      },
      'forum state converges after concurrent vote and pin'
    )
  }, 60_000)
}

test('forum pages pass redacted openings and answers on disk after restarting', async () => {
  if (!FORUMS_ENABLED) return
  const clock = new ManualClock()
  const hub = new Hub()
  const owner = await makeMember(hub, 'Editor', clock)
  const room = await owner.servers.create('History')
  const ch = await owner.servers.addChannel(room, 'Help', { kind: 'forum' })
  const send = async (body: string, thread?: string) => {
    await clock.advance(10)
    return owner.servers.messages.send(room, { ch, body, thread })
  }
  const root = await send('Older post')
  const next = await send('Newer post')
  const first = await send('Older reply', root)
  const second = await send('Newer reply', root)
  const removed = [await send('Hidden post'), await send('Hidden reply', root)]
  for (const id of removed) await owner.servers.messages.redact(room, id)
  stopMember(owner)
  const again = await restart(new Hub(), owner, clock)
  const latest = await again.servers.loadChannel(room, ch, { limit: 1 })
  expect(latest.messages.map(m => m.id)).toEqual([next])
  expect(latest.more).toBe(true)
  const older = await again.servers.loadChannel(room, ch, {
    limit: 1,
    before: latest.messages[0].sortKey,
  })
  expect(older.messages.map(m => m.id)).toEqual([root])
  expect(older.more).toBe(false)
  const thread = await again.servers.loadThread(room, root, { limit: 1 })
  expect(thread?.messages.map(m => m.id)).toEqual([second])
  expect(thread?.more).toBe(true)
  const replies = await again.servers.loadThread(room, root, {
    limit: 1,
    before: thread?.messages[0].sortKey,
  })
  expect(replies?.messages.map(m => m.id)).toEqual([first])
  expect(replies?.more).toBe(false)
}, 60_000)

test('revoking a posting role keeps its earlier question and answer readable after restart', async () => {
  if (!FORUMS_ENABLED) return
  const clock = new ManualClock()
  const hub = new Hub()
  const owner = await makeMember(hub, 'Moderator', clock)
  const member = await makeMember(hub, 'Author', clock)
  const room = await owner.servers.create('Help')
  await joinWithCode(clock, owner, room, member)
  const ch = await owner.servers.addChannel(room, 'Questions', { kind: 'forum' })
  const writer = await owner.servers.roles.createRole(room, {
    name: 'Ask questions',
    color: 0x336600,
    bits: 0,
  })
  const config: ForumOptions = {
    ...defaultForum,
    types: ['question'],
    default_type: 'question',
    posting: 'roles',
    post_roles: [writer],
    tags: [{ id: 'AAAAAAAAAAA', name: 'Official', pos: 0, mod: true }],
  }
  const access = (m: Member) => m.servers.views.view(room)?.channels.find(c => c.id === ch)?.forum
  const question = {
    ch,
    body: 'Where do I sign in?',
    forum: { title: 'Sign in', ptype: 'question', tags: [] } as const,
  }
  await owner.servers.forums.saveForum(room, ch, defaultForum, config, () => true)
  await pump(clock, () => access(member)?.options.posting === 'roles', 'posting restricted')
  await rejects(member.servers.messages.send(room, question), /Only some roles/)
  await owner.servers.roles.assignRole(room, member.node.ik, writer)
  await pump(clock, () => !!access(member)?.actor.roles.includes(writer), 'role granted')
  expect(access(member)?.actor.moderator).toBe(false)
  await rejects(
    member.servers.messages.send(room, {
      ...question,
      forum: { ...question.forum, tags: [config.tags[0].id] },
    }),
    /Only moderators/
  )
  const id = await member.servers.messages.send(room, question)
  const thread = (m: Member) => m.servers.loadThread(room, id)
  await pump(clock, async () => !!(await thread(owner))?.root?.forum, 'question received')
  const first = await owner.servers.messages.send(room, { ch, thread: id, body: 'At the desk' })
  const second = await owner.servers.messages.send(room, { ch, thread: id, body: 'Also online' })
  await pump(clock, async () => (await thread(member))?.messages.length === 2, 'answers received')
  const choose = (value: string | null) =>
    member.servers.forums.applyForumAction(
      room,
      ch,
      id,
      { kind: 'change', change: { field: 'answer', value } },
      () => true
    )
  await choose(first)
  await choose(second)
  await pump(
    clock,
    async () => (await thread(owner))?.root?.forum?.post?.state.answer === second,
    'replacement reached owner'
  )
  await owner.servers.roles.revokeRole(room, member.node.ik, writer)
  await pump(clock, () => access(member)?.actor.roles.includes(writer) === false, 'role revoked')
  stopMember(member)
  stopMember(owner)
  const again = await restart(new Hub(), member, clock)
  expect(access(again)?.actor.roles).not.toContain(writer)
  await rejects(again.servers.messages.send(room, question), /Only some roles/)
  expect((await thread(again))?.root?.forum?.post?.state.answer).toBe(second)
  expect((await thread(again))?.messages).toHaveLength(2)
}, 60_000)
