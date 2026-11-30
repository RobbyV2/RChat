import { testClock, type ManualTime } from './helpers/test_clock'
import { beforeEach, describe, expect, test } from 'bun:test'
import { useStore, resetSessionCaches } from '../store'
import type { AdminOverview, WsEvent } from '../types'
import { embed, me, media, member, msg, paged, serverDetail, user } from './fixtures'

let clock: ManualTime
beforeEach(() => {
  clock = testClock()
})

const dispatch = (ev: WsEvent) => useStore.getState().applyWsEvent(ev)
const st = () => useStore.getState()
const scoped = { server: 's', channel_id: 1, dm_id: null, dm_users: null }
const viewing = { kind: 'channel' as const, server: 's', channelId: 1 }
const frame = () => clock.pass(20)

beforeEach(() => {
  useStore.setState({
    me: null,
    view: null,
    messages: {},
    servers: {},
    members: {},
    interacted: {},
    dms: [],
    panel: null,
    adminOverview: null,
  })
})

describe('message', () => {
  test('channel message appends to the channel cache', () => {
    useStore.setState({ messages: { c1: [msg(10)] }, view: viewing })
    dispatch({ type: 'message', ...scoped, message: msg(11, { channel_id: 1 }) })
    expect(st().messages.c1.map(m => m.id)).toEqual([10, 11])
  })

  test('a channel that is not on screen keeps its cached list untouched', () => {
    const cached = [msg(10)]
    useStore.setState({ messages: { c1: cached }, view: { ...viewing, channelId: 2 } })
    dispatch({ type: 'message', ...scoped, message: msg(11, { channel_id: 1 }) })
    expect(st().messages.c1).toBe(cached)
  })

  test('thread reply bumps root reply_count and stays out of the channel list', () => {
    useStore.setState({
      messages: {
        c1: [msg(50, { reply_count: 1 })],
        t50: [msg(51, { thread_root_id: 50 })],
      },
      panel: { kind: 'thread', root: msg(50, { reply_count: 1 }) },
    })
    dispatch({
      type: 'message',
      ...scoped,
      message: msg(52, { channel_id: 1, thread_root_id: 50 }),
    })
    const s = st()
    expect(s.messages.t50.map(m => m.id)).toEqual([51, 52])
    expect(s.messages.c1.map(m => m.id)).toEqual([50])
    expect(s.messages.c1[0].reply_count).toBe(2)
    expect(s.panel?.kind === 'thread' && s.panel.root.reply_count).toBe(2)
  })
})

describe('message_deleted', () => {
  beforeEach(() => {
    useStore.setState({
      messages: {
        c1: [msg(50, { reply_count: 2 }), msg(60)],
        t50: [msg(51, { thread_root_id: 50 }), msg(52, { thread_root_id: 50 })],
      },
      panel: { kind: 'thread', root: msg(50, { reply_count: 2 }) },
    })
  })

  test('deleting a reply filters caches and decrements reply_count', () => {
    dispatch({ type: 'message_deleted', ...scoped, id: 51, thread_root_id: 50 })
    const s = st()
    expect(s.messages.t50.map(m => m.id)).toEqual([52])
    expect(s.messages.c1.find(m => m.id === 50)?.reply_count).toBe(1)
    expect(s.messages.c1.map(m => m.id)).toEqual([50, 60])
    expect(s.panel?.kind === 'thread' && s.panel.root.reply_count).toBe(1)
  })

  test('deleting the root drops the thread cache and closes the panel', () => {
    dispatch({ type: 'message_deleted', ...scoped, id: 50, thread_root_id: null })
    const s = st()
    expect(s.messages.t50).toBeUndefined()
    expect(s.messages.c1.map(m => m.id)).toEqual([60])
    expect(s.panel).toBeNull()
  })
})

describe('media / embeds patching via patchMessage', () => {
  test('media_removed marks removed across every cache', () => {
    useStore.setState({
      messages: {
        c1: [msg(70, { media: media() })],
        t70: [msg(70, { media: media() })],
      },
    })
    dispatch({
      type: 'media_removed',
      ...scoped,
      message_id: 70,
      removed_by_author: true,
    })
    for (const key of ['c1', 't70']) {
      const m = st().messages[key][0].media
      expect(m?.removed).toBe(true)
      expect(m?.removed_by_author).toBe(true)
    }
  })

  test('embeds_resolved sets the embed list', () => {
    useStore.setState({ messages: { c1: [msg(80)] } })
    dispatch({ type: 'embeds_resolved', ...scoped, message_id: 80, embeds: [embed(0)] })
    expect(st().messages.c1[0].embeds.map(e => e.ord)).toEqual([0])
  })

  test('embeds_resolved before the message is inserted lands on the later insert', () => {
    useStore.setState({ messages: { c1: [msg(10)] }, view: viewing })
    dispatch({ type: 'embeds_resolved', ...scoped, message_id: 80, embeds: [embed(0)] })
    dispatch({ type: 'message', ...scoped, message: msg(80, { channel_id: 1 }) })
    const stored = st().messages.c1.find(m => m.id === 80)
    expect(stored?.embeds.map(e => e.ord)).toEqual([0])
  })

  test('a later duplicate message echo does not clobber resolved embeds', () => {
    useStore.setState({ messages: { c1: [msg(80, { channel_id: 1 })] } })
    dispatch({ type: 'embeds_resolved', ...scoped, message_id: 80, embeds: [embed(0)] })
    dispatch({ type: 'message', ...scoped, message: msg(80, { channel_id: 1, embeds: [] }) })
    expect(st().messages.c1[0].embeds.map(e => e.ord)).toEqual([0])
  })

  test('resolved embeds end with the session, so the next one keeps its own message 80', () => {
    useStore.setState({ me: me('alice'), messages: { c1: [msg(80, { channel_id: 1 })] } })
    dispatch({ type: 'embeds_resolved', ...scoped, message_id: 80, embeds: [embed(0)] })
    resetSessionCaches()
    useStore.setState({ me: me('bob'), view: viewing, messages: { c1: [msg(10)] } })
    dispatch({ type: 'message', ...scoped, message: msg(80, { channel_id: 1, embeds: [] }) })
    expect(st().messages.c1.find(m => m.id === 80)?.embeds).toEqual([])
  })

  test('embeds_removed banner marks banner_removed; full removes the embed', () => {
    const placeholder = { width: 32, height: 18, thumbhash: '1QcSHQRnh493V4dIh4eXh1h4kJUI' }
    useStore.setState({
      messages: { c1: [msg(90, { embeds: [embed(0, { placeholder }), embed(1)] })] },
    })
    dispatch({ type: 'embeds_removed', ...scoped, message_id: 90, ord: 0, banner: true })
    let embeds = st().messages.c1[0].embeds
    expect(embeds.find(e => e.ord === 0)).toMatchObject({
      banner_removed: true,
      image_url: null,
      placeholder: null,
    })
    expect(embeds.find(e => e.ord === 1)?.banner_removed).toBe(false)
    dispatch({ type: 'embeds_removed', ...scoped, message_id: 90, ord: 1, banner: false })
    embeds = st().messages.c1[0].embeds
    expect(embeds.map(e => e.ord)).toEqual([0])
  })
})

describe('presence_changed', () => {
  test('patches loaded rows and adjusts online_count', async () => {
    useStore.setState({
      servers: { s: serverDetail('s', { online_count: 0 }) },
      members: { s: paged([member('bob', { online: false })]) },
    })
    dispatch({ type: 'presence_changed', server: 's', username: 'bob', online: true } as WsEvent)
    await frame()
    expect(st().servers.s.online_count).toBe(1)
    expect(st().members.s.list[0].online).toBe(true)
    dispatch({ type: 'presence_changed', server: 's', username: 'bob', online: false } as WsEvent)
    await frame()
    expect(st().servers.s.online_count).toBe(0)
    expect(st().members.s.list[0].online).toBe(false)
  })
})

describe('site-wide presence', () => {
  test('joins and leaves follow the online count the server sends, whatever is open', async () => {
    useStore.setState({
      me: me('alice'),
      view: { kind: 'dm', dmId: 4 },
      servers: { s: serverDetail('s', { member_count: 1, online_count: 1 }) },
      members: { s: paged([member('alice', { online: true })]) },
    })
    dispatch({ type: 'member_joined', server: 's', member: member('bob', { online: false }) })
    dispatch({
      type: 'presence_changed',
      server: 's',
      username: 'bob',
      online: true,
      online_count: 2,
    } as WsEvent)
    await frame()
    expect(st().servers.s.online_count).toBe(2)
    expect(st().members.s.list.find(m => m.username === 'bob')?.online).toBe(true)
    dispatch({ type: 'member_left', server: 's', username: 'bob' })
    dispatch({
      type: 'presence_changed',
      server: 's',
      username: 'bob',
      online: false,
      online_count: 1,
    } as WsEvent)
    await frame()
    expect(st().servers.s.member_count).toBe(1)
    expect(st().servers.s.online_count).toBe(1)
    expect(st().members.s.list.map(m => m.username)).toEqual(['alice'])
  })
})

describe('presence_mode', () => {
  test('syncs appear_offline only for the signed-in user', () => {
    useStore.setState({ me: me('alice') })
    dispatch({ type: 'presence_mode', username: 'bob', appear_offline: true })
    expect(st().me?.appear_offline).toBe(false)
    dispatch({ type: 'presence_mode', username: 'alice', appear_offline: true })
    expect(st().me?.appear_offline).toBe(true)
    dispatch({ type: 'presence_mode', username: 'alice', appear_offline: false })
    expect(st().me?.appear_offline).toBe(false)
  })
})

describe('membership count math', () => {
  test('member_joined bumps member_count and adds the row', () => {
    useStore.setState({
      me: me('alice'),
      servers: { s: serverDetail('s', { member_count: 1 }) },
      members: { s: paged([member('alice')]) },
    })
    dispatch({ type: 'member_joined', server: 's', member: member('bob') })
    expect(st().servers.s.member_count).toBe(2)
    expect(st().members.s.list.map(m => m.username)).toEqual(['alice', 'bob'])
  })

  test('member_left decrements member_count and removes the row', () => {
    useStore.setState({
      me: me('alice'),
      servers: { s: serverDetail('s', { member_count: 2 }) },
      members: { s: paged([member('alice'), member('bob')]) },
    })
    dispatch({ type: 'member_left', server: 's', username: 'bob' })
    expect(st().servers.s.member_count).toBe(1)
    expect(st().members.s.list.map(m => m.username)).toEqual(['alice'])
  })

  test('member_kicked mirrors member_left', () => {
    useStore.setState({
      me: me('alice'),
      servers: { s: serverDetail('s', { member_count: 2 }) },
      members: { s: paged([member('alice'), member('bob')]) },
    })
    dispatch({ type: 'member_kicked', server: 's', username: 'bob', banned: false })
    expect(st().servers.s.member_count).toBe(1)
    expect(st().members.s.list.map(m => m.username)).toEqual(['alice'])
  })

  test('a ban of someone else mirrors a kick', () => {
    useStore.setState({
      me: me('alice'),
      servers: { s: serverDetail('s', { member_count: 2 }) },
      members: { s: paged([member('alice'), member('bob')]) },
      notices: [],
    })
    dispatch({ type: 'member_kicked', server: 's', username: 'bob', banned: true })
    expect(st().servers.s.member_count).toBe(1)
    expect(st().members.s.list.map(m => m.username)).toEqual(['alice'])
    expect(st().notices).toEqual([])
  })

  test('being banned or kicked drops the server and says so; leaving stays quiet', () => {
    const club = {
      name: 's',
      display_name: 'Club',
      creator: null,
      is_admin: false,
      banner_color: null,
      icon_image: null,
      icon_kind: 'identicon' as const,
      name_color: null,
      profiles_mode: 'all' as const,
      timed_out_remaining: null,
      timed_out_until: null,
    }
    const other = {
      name: 't',
      display_name: 'Other',
      creator: null,
      is_admin: false,
      banner_color: null,
      icon_image: null,
      icon_kind: 'identicon' as const,
      name_color: null,
      profiles_mode: 'all' as const,
      timed_out_remaining: null,
      timed_out_until: null,
    }
    const third = {
      name: 'u',
      display_name: 'Third',
      creator: null,
      is_admin: false,
      banner_color: null,
      icon_image: null,
      icon_kind: 'identicon' as const,
      name_color: null,
      profiles_mode: 'all' as const,
      timed_out_remaining: null,
      timed_out_until: null,
    }
    useStore.setState({
      me: me('alice', { servers: [club, other, third] }),
      servers: { s: serverDetail('s', { display_name: 'Club' }) },
      members: { s: paged([member('alice')]) },
      notices: [],
    })
    dispatch({ type: 'member_left', server: 'u', username: 'alice' })
    expect(st().notices).toEqual([])
    dispatch({ type: 'member_kicked', server: 't', username: 'alice', banned: false })
    dispatch({ type: 'member_kicked', server: 's', username: 'alice', banned: true })
    const s = st()
    expect(s.servers.s).toBeUndefined()
    expect(s.members.s).toBeUndefined()
    expect(s.me?.servers).toEqual([])
    expect(s.notices.map(n => `${n.lead} ${n.name}`)).toEqual([
      'You were removed from Other',
      'You were banned from Club',
    ])
  })

  test('banned purges the user everywhere but leaves member_count to member events', () => {
    useStore.setState({
      me: me('alice'),
      servers: { s: serverDetail('s', { member_count: 3 }) },
      members: { s: paged([member('alice'), member('bob')]) },
      dms: [
        {
          id: 1,
          other: user('bob'),
          is_self: false,
          closed: false,
          friend: false,
          last_message_at: null,
          last_message_id: null,
          seal: { forced: false, on: false },
        },
      ],
      messages: { c1: [msg(1, { author: user('bob') }), msg(2, { author: user('alice') })] },
      adminOverview: { user_count: 5, server_count: 2 } as AdminOverview,
    })
    dispatch({ type: 'banned', username: 'bob' })
    const s = st()
    expect(s.members.s.list.map(m => m.username)).toEqual(['alice'])
    expect(s.dms).toHaveLength(0)
    expect(s.messages.c1.map(m => m.id)).toEqual([2])
    expect(s.adminOverview?.user_count).toBe(4)
    expect(s.servers.s.member_count).toBe(3)
  })
})

describe('confirm dialog', () => {
  test('every request gets a fresh sequence number, even with the same title', () => {
    const req = { title: 'Change Password', body: '', confirm: 'Change', action: () => {} }
    st().askConfirm(req)
    const first = st().confirmSeq
    st().askConfirm({ ...req })
    expect(st().confirmSeq).toBe(first + 1)
  })
})
