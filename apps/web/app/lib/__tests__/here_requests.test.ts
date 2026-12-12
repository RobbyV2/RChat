import { expect, test } from 'bun:test'
import { ApiError } from '../api'
import { hereRequests } from '../here_requests'
import { hasInviteCode } from '../p2p/flows'
import { emptySelection } from '../selection'
import { ChannelPermBit } from '../types'
import { me, msg, serverDetail, summary, textChannel, user } from './fixtures'
import { testAccount } from './test_account'
import { createPeerFixture, peerServerView } from './peer_fixture'
import type { P2pMessage } from '../p2p/dm'
import { P } from '../p2p/state'

const refusal = (promise: Promise<unknown>) =>
  promise.then(
    () => null,
    (e: Error) => e.message
  )

const server = 'harbor'
const channel = 17
const view = { kind: 'channel' as const, server, channelId: channel }
const mine = msg(11, { author: user('ann'), channel_id: channel, content: 'earlier' })
const theirs = msg(12, { author: user('bob'), channel_id: channel, content: 'latest' })
const place = () => {
  const account = testAccount('ann')
  account.store.setState(s => ({
    me: me('ann', { servers: [summary(server, { is_admin: true })] }),
    guest: false,
    home: false,
    settings: {
      ...s.settings,
      pins: true,
      reactions: true,
      threads: true,
      replies: true,
      edits: true,
    },
    view,
    servers: {
      [server]: serverDetail(server, {
        channels: [{ ...textChannel(channel), topic: 'the topic', my_perms: (1n << 45n) - 1n }],
        everyone_perms: 0n,
      }),
    },
    messages: { c17: [mine, theirs] },
  }))
  return account
}

test('the channel offers only actions that apply to the target, including an earlier selected message', () => {
  const account = place()
  const all = hereRequests(account)
  expect(all.map(a => a.id)).toEqual([
    'here_send',
    'here_reply',
    'here_edit',
    'here_react',
    'here_pin',
    'here_thread',
    'here_topic',
    'here_slowmode',
    'here_disappearing',
    'here_invite',
    'here_channel',
    'here_people',
  ])
  expect(all.find(a => a.id === 'here_edit')?.field?.initial).toBe('earlier')
  expect(hereRequests(account, '12').map(a => a.id)).not.toContain('here_edit')
  account.store.setState({
    selection: { ...emptySelection('c17'), ids: new Set([11]), anchor: 11 },
  })
  expect(hereRequests(account).find(a => a.id === 'here_edit')?.title).toBe('Edit this message')
  const edit = hereRequests(account).find(a => a.id === 'here_edit')!
  account.store.setState({ messages: { c17: [theirs] } })
  expect(edit.inspect('new').unavailable).toBe(true)
  expect(hereRequests(account, '11').some(a => a.id === 'here_reply')).toBe(false)
})

test('closing a channel to member posts preserves edits and reactions on earlier messages', () => {
  const account = place()
  account.store.setState(s => ({
    servers: {
      [server]: {
        ...s.servers[server],
        channels: s.servers[server].channels.map(ch => ({ ...ch, member_posts: false })),
      },
    },
  }))
  const commands = hereRequests(account, '11').map(a => a.id)
  expect(commands).toContain('here_edit')
  expect(commands).toContain('here_react')
  for (const id of ['here_send', 'here_reply', 'here_thread']) expect(commands).not.toContain(id)
})

test('the same root displayed in both lists uses the list where the message was focused', async () => {
  const account = place()
  account.store.setState({ panel: { kind: 'thread', root: mine } })
  const main = hereRequests(account, '11', 'main').find(a => a.id === 'here_send')!
  const thread = hereRequests(account, '11', 'thread').find(a => a.id === 'here_send')!
  expect(main.place).toEqual(view)
  expect(thread.place).toEqual({ kind: 'thread', place: view, root: mine.id })
  expect(main.key).not.toBe(thread.key)
  account.store.setState({ panel: null })
  expect(thread.inspect('hi').unavailable).toBe(true)
  expect(main.inspect('hi').problem).toBeNull()
})

test('losing membership closes admin forms when cached channel details grant invite rights', () => {
  const account = place()
  const old = hereRequests(account)
  account.store.setState({ me: me('ann') })
  for (const id of [
    'here_invite',
    'here_people',
    'here_channel',
    'here_topic',
    'here_slowmode',
    'here_disappearing',
  ]) {
    expect(old.find(a => a.id === id)!.inspect('x').unavailable).toBe(true)
    expect(hereRequests(account).some(a => a.id === id)).toBe(false)
  }
})

test('a reply uses the held message and the normal outbox without taking the draft or its attachment', async () => {
  const account = place()
  const key = 'c17'
  const stored = {
    file: new File(['notes'], 'note.txt'),
    scope: key,
    mode: 'server' as const,
    spoiler: false,
    alt: '',
  }
  account.store.setState({
    drafts: { [key]: 'still writing' },
    pending: { [key]: stored },
    replying: { [key]: { message: mine, mention: false } },
  })
  let requested: unknown = null
  account.api.sendChannelMessage = async (id, text, opts) => {
    requested = [id, text, opts?.reply_to]
    return msg(51, { author: user('ann'), channel_id: channel, content: text })
  }
  const reply = hereRequests(account).find(a => a.id === 'here_reply')!
  account.store.setState({ messages: { [key]: [mine, theirs, msg(13, { channel_id: channel })] } })
  const result = await reply.run('from palette')
  expect(requested).toEqual([channel, 'from palette', theirs.id])
  expect(account.store.getState().pending[key]).toBe(stored)
  expect(account.store.getState().replying[key]?.message).toBe(mine)
  expect(account.store.getState().drafts[key]).toBe('still writing')
  const jumps: unknown[][] = []
  account.store.setState({ openMessage: async (...a) => void jumps.push(a) })
  await result.jump?.()
  expect(jumps).toEqual([[51, 'push', view, null]])
})

test('the receipt surfaces a refusal and a stale form cannot move a message into another place', async () => {
  const account = place()
  const send = hereRequests(account).find(a => a.id === 'here_send')!
  let calls = 0
  account.api.sendChannelMessage = async () => {
    calls++
    throw new ApiError('Channel is read-only', 403)
  }
  expect(await refusal(send.run('failed'))).toBe('Channel is read-only')
  expect(calls).toBe(1)
  expect(account.store.getState().outbox.c17).toBeUndefined()
  account.store.setState({ view: { kind: 'dm', dmId: 2 } })
  expect(send.inspect('later').unavailable).toBe(true)
  expect(await refusal(send.run('later'))).toBe("You can't send messages here")
  expect(calls).toBe(1)
})

test('an earlier failed composer send releases a waiting form and allows one corrected submission', async () => {
  const account = place()
  const actual: string[] = []
  let rejectFirst!: (e: Error) => void
  const first = new Promise<never>((_, reject) => {
    rejectFirst = reject
  })
  account.api.sendChannelMessage = async (_id, text) => {
    actual.push(text)
    if (text === 'first') return first
    return msg(52, { author: user('ann'), channel_id: channel, content: text })
  }
  const form = hereRequests(account).find(a => a.id === 'here_send')!
  account.store.getState().sendMessage('first')
  const second = refusal(form.run('second'))
  rejectFirst(new ApiError('The first send failed', 500))
  expect(await second).toContain('Retry the failed message')
  expect(actual).toEqual(['first'])
  const queue = account.store.getState().outbox.c17!
  expect(queue.map(r => [r.msg.content, r.status])).toEqual([['first', 'failed']])
  account.store.getState().cancelOutgoing('c17', queue[0].tempId)
  expect((await form.run('corrected')).message).toBe('Sent in')
  expect(actual).toEqual(['first', 'corrected'])
})

test('starting a thread delivers to its held root and reports the new reply as its jump target', async () => {
  const account = place()
  const threads: unknown[] = []
  account.api.sendThreadMessage = async (id, text, opts) => {
    threads.push([id, text, opts])
    return msg(51, { author: user('ann'), channel_id: channel, thread_root_id: id, content: text })
  }
  const start = hereRequests(account, '11').find(a => a.id === 'here_thread')!
  const sent = await start.run('thread reply')
  expect(threads).toEqual([[11, 'thread reply', { no_previews: true }]])
  account.store.setState({ openMessage: async (...args) => void threads.push(args) })
  await sent.jump?.()
  expect(threads.at(-1)).toEqual([51, 'push', view, 11])
})

test('slow mode and length stop a send locally, and sensitive invite codes require confirmation', async () => {
  const account = place()
  const send = hereRequests(account).find(a => a.id === 'here_send')!
  expect(send.inspect('x'.repeat(send.field!.max! + 1)).problem).toContain('characters')
  const code = 'rci1.' + 'A'.repeat(28)
  expect(hasInviteCode(code)).toBe(true)
  expect(send.inspect(code).confirm).toContain('invite code')
  expect(await refusal(send.run(code))).toContain('invite code')
  let posts = 0
  account.api.sendChannelMessage = async () => {
    posts++
    return msg(22, { channel_id: channel, author: user('ann') })
  }
  await send.run(code, true)
  expect(posts).toBe(1)
  account.store.setState(s => ({
    me: me('ann', { servers: [summary(server)] }),
    servers: {
      [server]: {
        ...s.servers[server],
        my_perms: 0n,
        channels: [
          {
            ...textChannel(channel),
            slowmode_seconds: 30,
            my_perms: ChannelPermBit.SendMessages | ChannelPermBit.ViewChannels,
          },
        ],
      },
    },
    slowPosts: { [channel]: { sent: 0, retry: account.time.now() + 15000, interval: 30 } },
  }))
  expect(send.inspect('hold').until).toBeGreaterThan(account.time.now())
  expect(await refusal(send.run('hold'))).toContain('Slow mode')
  expect(posts).toBe(1)
})

test('commands in a DM use its send path and require a selected row to act on a message', () => {
  const account = place()
  const dm = { id: 6, other: user('bob'), last_message_at: null }
  account.store.setState({
    view: { kind: 'dm', dmId: 6 },
    dms: [dm] as never,
    messages: { d6: [{ ...mine, channel_id: null, dm_id: 6 }] },
  })
  expect(hereRequests(account).map(a => a.id)).toEqual(['here_send'])
  expect(hereRequests(account, '11').map(a => a.id)).toContain('here_edit')
  account.store.setState({ blocked: { bob: true } as never })
  expect(hereRequests(account).map(a => a.id)).not.toContain('here_send')
})

test('a guest can send only when guest posting in the open channel is ready', () => {
  const account = place()
  account.store.setState(s => ({
    me: null,
    guest: true,
    guestPosting: { [channel]: 'ready' },
    guestServers: [server],
    settings: { ...s.settings, guests_enabled: true, guest_chat_enabled: true },
    servers: { [server]: { ...s.servers[server], guest_chat: true } },
  }))
  const commands = hereRequests(account)
  expect(commands.map(a => a.id)).toContain('here_send')
  expect(commands.map(a => a.id)).not.toContain('here_react')
  expect(commands.map(a => a.id)).not.toContain('here_topic')
  account.store.setState({ guestPosting: { [channel]: 'paused' } })
  expect(commands.find(a => a.id === 'here_send')!.inspect('no').unavailable).toBe(true)
})

const said = (id: string, sender: string): P2pMessage =>
  ({
    id,
    sender,
    body: id,
    ts: 5,
    sentTs: 5,
    att: [],
    reactions: [],
    mentions: [],
    reply: null,
    fwd: null,
    edited: null,
    pinned: null,
    pending: false,
    failed: false,
  }) as unknown as P2pMessage

test('a room submits stable event IDs through its own identity, preserving a separate peer draft', async () => {
  const account = place()
  const app = createPeerFixture(account, 'ann')
  const ch = 'deck',
    room = 'room'
  const chRow = { id: ch, kind: 'text', name: 'deck', perms: (1n << 35n) - 1n }
  const peer = peerServerView(room, 'A', {
    perms: P.ManageChannels | P.Invite,
    channels: [chRow] as never,
  })
  app.useP2p.setState({
    enabled: true,
    account: 'ann',
    me: 'A',
    home: true,
    status: 'online',
    server: { room, ch },
    servers: { [room]: peer },
    reader: false,
    elsewhere: false,
    chat: {
      room,
      ch,
      messages: [said('first', 'A'), said('second', 'B')],
      missed: [],
      more: false,
      loading: false,
    } as never,
    drafts: { 'room/deck': 'peer draft' },
  })
  const posts: unknown[][] = []
  app.p2pDm.post = async (...a) => {
    posts.push(a)
    return 'evt'
  }
  const requests = hereRequests(account, 'first')
  const reply = requests.find(r => r.id === 'here_reply')!
  expect(reply?.title).toBe('Reply to this message')
  const result = await reply.run('hello')
  expect(posts).toEqual([['room/deck', 'hello', { reply: 'first' }]])
  expect(app.useP2p.getState().drafts['room/deck']).toBe('peer draft')
  app.p2pOpenAt = async (...a) => void posts.push(a)
  await result.jump?.()
  expect(posts.at(-1)).toEqual([room, ch, 'evt'])
  const slow = requests.find(r => r.id === 'here_slowmode')!
  app.p2pServer.editChannel = async (...a) => {
    posts.push(a)
    return 'changed'
  }
  await slow.run('30')
  expect(posts.at(-1)).toEqual([room, ch, { slow: 30 }, true])
  const timers = requests.find(r => r.id === 'here_disappearing')!
  expect(timers.field?.choices?.[0].value).toBe('0')
  expect(timers.inspect('1').problem).not.toBeNull()
  expect(timers.inspect('300').problem).toBeNull()
  await timers.run('300')
  expect(posts.at(-1)).toEqual([room, ch, { disappear_seconds: 300 }, true])
  app.p2pServer.issueCode = async (_room, _ttl, _label, _opts, checked) => {
    if (checked) throw new Error('Invites are paused until tomorrow')
    return null
  }
  const invite = requests.find(r => r.id === 'here_invite')!
  expect(await refusal(invite.run(''))).toBe('Invites are paused until tomorrow')
  app.useP2p.setState({ reader: true })
  expect(reply.inspect('no').unavailable).toBe(true)
  expect(slow.inspect('30').unavailable).toBe(true)
})
