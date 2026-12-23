import { expect, test } from 'bun:test'
import { rejects } from 'node:assert/strict'
import { FORUMS_ENABLED, defaultForum, type ForumOptions } from '../forum/rules'
import { P } from '../p2p/state'
import { Hub, joinWithCode, makeMember, ManualClock, pump, type Member } from './p2p_server_net'

if (!FORUMS_ENABLED) {
  test('a client without forums cannot create one', async () => {
    const owner = await makeMember(new Hub(), 'Alice', new ManualClock())
    const room = await owner.servers.create('Readers')
    await rejects(async () => owner.servers.addChannel(room, 'Questions', { kind: 'forum' }))
    expect(owner.servers.views.view(room)?.channels.some(c => c.kind === 'forum')).toBe(false)
  })
} else {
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
