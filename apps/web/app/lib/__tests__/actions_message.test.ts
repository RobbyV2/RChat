import { afterEach, beforeAll, expect, test } from 'bun:test'
import { HostedServer } from '../place/place'
import { client } from '../client/client'
import {
  AlarmClock,
  AtSign,
  Check,
  Clock,
  Command,
  Copy,
  ExternalLink,
  Forward,
  Hash,
  Link,
  Lock,
  Mail,
  LockOpen,
  MessageCircle,
  MessageSquareText,
  Pencil,
  Pin,
  PinOff,
  Reply,
  Server,
  SquareCheckBig,
  Trash2,
  UserCheck,
  UserPlus,
  UserX,
  Users,
} from 'lucide-react'
import { ctxFor, paletteCtx, refreshCtx } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { messageFlags } from '../place/rows'
import { menuItems, openActionMenu } from '../actions/menu'
import { locateOnce } from '../forward_locate'
import { paletteCommands } from '../actions/palette'
import { closePalette } from '../palette_store'
import { allActions, runAction } from '../actions/registry'
import type { Target } from '../actions/types'
import type { InboxEntry } from '../inbox'
import { emptyLayout } from '../nav_layout'
import { EMPTY_NOTIFY } from '../notify'
import { setSharing, sharing } from '../platform'
import { useStore, type ConfirmRequest, type ContextMenuItem } from '../store'
import type { RChatState } from '../store_types'
import { ChannelPermBit, Perm, type Member, type Message, type Poll } from '../types'
import {
  dmWith,
  drain,
  embed,
  me,
  member,
  msg,
  paged,
  role,
  serverDetail,
  summary,
  user,
} from './fixtures'

const realSharing = sharing()
const g = globalThis as { window?: unknown }
const realWindow = g.window
const initial = useStore.getState()
const realFns = Object.fromEntries(
  Object.entries(initial).filter(([, v]) => typeof v === 'function')
)

beforeAll(registerAppActions)

afterEach(() => {
  setSharing(realSharing)
  g.window = realWindow
  useStore.setState(initial, true)
})

const T0 = 1_700_000_000
const MOD =
  Perm.Kick |
  Perm.BanMembers |
  Perm.TimeoutMembers |
  Perm.DeleteMessages |
  Perm.ManageAdmins |
  Perm.AssignRoles

const poll = (over: Partial<Poll> = {}): Poll => ({
  kind: 'single',
  question: 'Q?',
  options: [],
  anonymous: false,
  show_results: 'always',
  allow_change: true,
  allow_add: false,
  min_choices: 1,
  max_choices: 1,
  scale: null,
  closes_at: null,
  closed: false,
  voters: 2,
  results: { counts: [], rounds: [], winner: null, distribution: [], average: null },
  mine: null,
  ...over,
})

const by = (id: number, author: string, over: Partial<Message> = {}) =>
  msg(id, {
    author: user(author, author === 'bob' ? { display_name: 'Bobby' } : {}),
    created_at: T0 + id,
    content: `m${id}`,
    ...over,
  })

const own = by(10, 'alice')
const bobs = by(11, 'bob')
const zeds = by(12, 'zed')
const pinNotice = by(13, 'alice', { kind: 'pin', content: '', pin_message_id: 10 })
const join = by(14, 'carol', { kind: 'join', content: '' })
const hook = by(15, '@webhook:7', { webhook: { id: 7, embeds: [] } })
const autoPost = by(90, '@auto:4')
const bobPoll = by(16, 'bob', { kind: 'poll', content: '', poll: poll() })
const ownClosedPoll = by(17, 'alice', { kind: 'poll', content: '', poll: poll({ closed: true }) })
const bobPinned = by(18, 'bob', { pinned_at: T0 + 500 })
const blank = by(19, 'bob', { content: '   ' })
const anonPoll = by(21, 'bob', { kind: 'poll', content: '', poll: poll({ anonymous: true }) })
const expiredPoll = by(22, 'bob', { kind: 'poll', content: '', poll: poll({ closes_at: T0 }) })
const carols = by(23, 'carol')
const root = by(30, 'bob', { reply_count: 3 })
const ownReply = by(31, 'alice', { thread_root_id: 30 })
const bobReply = by(32, 'bob', { thread_root_id: 30 })
const pollReply = by(33, 'bob', { thread_root_id: 30, kind: 'poll', content: '', poll: poll() })
const withEmbeds = by(34, 'alice', {
  content: 'see https://e1.com and https://e2.com',
  embeds: [
    embed(1, { image_url: '/api/messages/34/embeds/1/image?v=ab' }),
    embed(2, { image_url: null }),
  ],
})
const bobEmbed = by(35, 'bob', {
  content: 'see https://e1.com',
  embeds: [embed(1, { image_url: '/api/messages/35/embeds/1/image?v=ab' })],
})
const ownRoot = by(36, 'alice')
const dmOwn = by(40, 'alice', { channel_id: null, dm_id: 9 })
const dmBob = by(41, 'bob', { channel_id: null, dm_id: 9 })
const dmPin = by(43, 'bob', { channel_id: null, dm_id: 9, kind: 'pin', content: '' })
const readOnlyBob = by(50, 'bob', { channel_id: 2 })

interface State {
  perms?: bigint
  owner?: boolean
  siteAdmin?: boolean
  guest?: boolean
  bob?: Partial<Member>
  bobTimedOut?: boolean
  meTimedOut?: boolean
  notMember?: boolean
  blocked?: string[]
  friends?: string[]
  view?: 'c1' | 'c2' | 'd9'
  thread?: Message
  // What alice holds in #news, when the server says so.
  news?: bigint
}

// Alice in server s (#general 1, read-only #news 2): her role r1 carries `perms`; bob holds
// Helper (r3); Moderator (r2) is free; zed has left.
const state = (o: State = {}) => {
  const c1 = [own, bobs, zeds, pinNotice, join, hook, bobPoll, ownClosedPoll, bobPinned, blank]
  c1.push(anonPoll, expiredPoll, carols, root, withEmbeds, bobEmbed, ownRoot)
  const view = o.view ?? 'c1'
  useStore.setState({
    ...realFns,
    token: o.guest ? null : 'tok',
    guest: !!o.guest,
    guestPosting: {},
    me: o.guest
      ? null
      : me('alice', {
          is_site_admin: !!o.siteAdmin,
          servers: o.notMember
            ? []
            : [
                summary('s', {
                  display_name: 'Space',
                  is_admin: !!o.owner,
                  ...(o.meTimedOut ? { timed_out_until: Date.now() / 1000 + 3600 } : {}),
                }),
              ],
        }),
    servers: {
      s: serverDetail('s', {
        display_name: 'Space',
        roles: [
          role(1, '#f00', o.perms ?? 0n),
          { ...role(2, '#0f0', 0n), name: 'Moderator' },
          { ...role(3, '#00f', 0n), name: 'Helper' },
        ],
        channels: [
          {
            id: 1,
            name: 'general',
            kind: 'text',
            slowmode_seconds: 0,
            category_id: null,
            my_perms: null,
            topic: null,
          },
          {
            category_id: null,
            my_perms: null,
            topic: null,
            id: 2,
            name: 'news',
            kind: 'text',
            slowmode_seconds: 0,
            ...(o.news === undefined ? {} : { my_perms: o.news }),
          },
        ],
        read_only: [2],
      }),
    },
    members: {
      s: paged([
        member('alice', { role_ids: [1], is_admin: !!o.owner }),
        member('bob', { display_name: 'Bobby', role_ids: [3], ...o.bob }),
        member('carol'),
      ]),
    },
    memberInfo: { s: { zed: null } },
    timeouts: o.bobTimedOut ? { s: { bob: { ends: Date.now() + 3_600_000, reason: '' } } } : {},
    blocked: Object.fromEntries((o.blocked ?? []).map(n => [n, true])),
    friends: paged((o.friends ?? []).map(n => ({ user: user(n), since: 1, online: false }))),
    onlineFriends: paged([]),
    incomingRequests: paged([]),
    outgoingRequests: paged([]),
    dms: [dmWith(9, user('bob', { display_name: 'Bobby' }))],
    layout: { ...emptyLayout },
    notifyPrefs: EMPTY_NOTIFY,
    messages: {
      c1,
      c2: [readOnlyBob],
      d9: [dmOwn, dmBob, dmPin],
      t30: [ownReply, bobReply, pollReply],
      t36: [],
    },
    newer: {},
    stale: {},
    wsStatus: 'green',
    view:
      view === 'd9'
        ? { kind: 'dm', dmId: 9 }
        : { kind: 'channel', server: 's', channelId: view === 'c2' ? 2 : 1 },
    panel: o.thread ? { kind: 'thread', root: o.thread } : null,
  } as Partial<RChatState>)
}

const listOf = (m: Message) =>
  m.thread_root_id !== null
    ? `t${m.thread_root_id}`
    : m.dm_id !== null
      ? `d${m.dm_id}`
      : `c${m.channel_id}`
const at = (m: Message, list = listOf(m)): Target => ({ kind: 'message', message: m, list })
const inThread = (m: Message, rootId = 30) => at(m, `t${rootId}`)
const items = (t: Target) => menuItems(ctxFor(useStore.getState(), t, 'menu'))
const labels = (t: Target) => items(t).map(i => i.label)
const row = (t: Target, label: string) => items(t).find(i => i.label === label)

const COPIES = ['Copy Text', 'Copy Message Link', 'Copy Timestamp', 'Copy Message ID']
const COPY_ALL = [...COPIES, 'Copy User ID']
const MESSAGE_TOOLS = ['Message commands', ...COPY_ALL]
const PERSON = ['Add friend', 'Block']

type Call = unknown[]
const recorder = () => {
  const calls: Call[] = []
  const fns: Record<string, unknown> = {}
  for (const [name, f] of Object.entries(realFns)) {
    if (typeof f !== 'function' || name === 'openContextMenu' || name === 'closeContextMenu')
      continue
    fns[name] = (...a: unknown[]) => {
      calls.push([name, ...a])
      return Promise.resolve()
    }
  }
  fns.askConfirm = (c: ConfirmRequest) => {
    calls.push(['askConfirm', c.title, c.body, c.confirm])
    c.action('')
  }
  useStore.setState(fns as Partial<RChatState>)
  setSharing({ ...realSharing, copyText: async t => (calls.push(['copy', t]), true) })
  g.window = {
    matchMedia: () => ({ matches: false }),
    location: { origin: 'https://x.test', protocol: 'https:' },
  }
  return calls
}

const effects = async (rows: ContextMenuItem[]) => {
  const out: [string, Call[]][] = []
  for (const r of rows)
    for (const leaf of r.submenu ?? [r]) {
      const calls = recorder()
      leaf.action?.()
      await drain()
      const { view } = client.palette.store.getState()
      if (view.kind === 'here') {
        calls.push(['openHereRequest', view.request.id])
        closePalette()
      }
      out.push([leaf.label, [...calls]])
    }
  return out
}

const here = () => HostedServer.open(client.shown(), 's')

test('own message in #general', () => {
  state({ perms: Perm.DeleteMessages })
  expect(labels(at(own))).toEqual([
    'Edit Message',
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
  state()
  expect(labels(at(own))).toEqual([
    'Edit Message',
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
})

test("another member's message, as a plain member", () => {
  state()
  expect(labels(at(bobs))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    ...PERSON,
    'Select Message',
    ...MESSAGE_TOOLS,
  ])
})

test('as a moderator: moderation after DM, Assign Role as a submenu', () => {
  state({ perms: MOD })
  expect(labels(at(bobs))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    'Staff notes',
    'Warn',
    'Kick',
    'Ban from server',
    'Time Out',
    'Assign Role',
    ...PERSON,
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
  expect(row(at(bobs), 'Assign Role')?.submenu?.map(i => [i.label, !!i.danger])).toEqual([
    ['Assign r1', false],
    ['Assign Moderator', false],
    ['Remove Helper', true],
  ])
  state({ perms: MOD, bobTimedOut: true })
  expect(labels(at(bobs)).slice(7, 13)).toEqual([
    'Staff notes',
    'Warn',
    'Kick',
    'Ban from server',
    'Change Timeout',
    'Remove Timeout',
  ])
})

test('admin rows on a message: never on your own, Revoke Admin is danger', () => {
  state({ owner: true, bob: { is_admin: true, perms: Perm.Kick } })
  expect(
    items(at(bobs))
      .map(i => [i.label, !!i.danger])
      .slice(4, 15)
  ).toEqual([
    ['Mark Unread', false],
    ['Remind me', false],
    ['Pin Message', false],
    ['Staff notes', false],
    ['Warn', true],
    ['Kick', true],
    ['Revoke Their Invites', true],
    ['Ban from server', true],
    ['Time Out', true],
    ['Revoke Admin', true],
    ['Transfer Admin', true],
  ])
  state({
    perms: Perm.ManageAdmins | Perm.AssignRoles | Perm.Kick | Perm.BanMembers,
    bob: { is_admin: true, perms: Perm.Kick },
  })
  expect(labels(at(bobs))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Staff notes',
    'Warn',
    'Kick',
    'Ban from server',
    'Revoke Admin',
    'Transfer Admin',
    'Assign Role',
    ...PERSON,
    'Select Message',
    ...MESSAGE_TOOLS,
  ])
  state({ owner: true })
  expect(labels(at(bobs)).slice(7, 15)).toEqual([
    'Staff notes',
    'Warn',
    'Kick',
    'Revoke Their Invites',
    'Ban from server',
    'Time Out',
    'Promote to Admin',
    'Transfer Admin',
  ])
  expect(labels(at(own))).toEqual([
    'Edit Message',
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    'Assign Role',
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
  expect(row(at(own), 'Assign Role')?.submenu?.map(i => i.label)).toEqual([
    'Remove r1',
    'Assign Moderator',
    'Assign Helper',
  ])
})

test('an author who left: no Kick, Ban or Time Out', () => {
  state()
  expect(labels(at(zeds))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    ...PERSON,
    'Select Message',
    ...MESSAGE_TOOLS,
  ])
  state({ perms: MOD })
  expect(labels(at(zeds))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    'Assign Role',
    ...PERSON,
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
  state({ owner: true })
  expect(labels(at(zeds)).slice(6, 10)).toEqual([
    'Pin Message',
    'Promote to Admin',
    'Transfer Admin',
    'Assign Role',
  ])
  state({ perms: MOD })
  useStore.setState({ memberInfo: {} })
  expect(labels(at(zeds)).slice(7, 12)).toEqual([
    'Staff notes',
    'Warn',
    'Kick',
    'Ban from server',
    'Time Out',
  ])
})

test('an author who left: each role choice runs nothing and says so', async () => {
  state({ perms: MOD })
  const roles = row(at(zeds), 'Assign Role')!.submenu!
  expect(roles.map(i => i.label)).toEqual(['Assign r1', 'Assign Moderator', 'Assign Helper'])
  expect(await effects(roles)).toEqual(
    roles.map(r => [r.label, [['showToast', "That's no longer available"]]])
  )
})

test('a pin notice offers delete, select and its id only', () => {
  state({ perms: Perm.DeleteMessages })
  expect(labels(at(pinNotice))).toEqual(['Delete Message', 'Select Message', 'Copy Message ID'])
  state()
  expect(labels(at(pinNotice))).toEqual(['Delete Message', 'Select Message', 'Copy Message ID'])
  state({ view: 'd9' })
  expect(labels(at(dmPin))).toEqual(['Copy Message ID'])
})

test('a system notice offers its id, and delete and select to moderators', () => {
  state()
  expect(labels(at(join))).toEqual(['Copy Message ID'])
  state({ perms: Perm.DeleteMessages })
  expect(labels(at(join))).toEqual(['Delete Message', 'Select Message', 'Copy Message ID'])
  expect(items(at(join)).map(i => [i.icon, !!i.danger])).toEqual([
    [Trash2, true],
    [SquareCheckBig, false],
    [Hash, false],
  ])
})

test('a webhook author: no person rows, its webhook id instead of a user id', () => {
  state()
  expect(labels(at(hook))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Mark Unread',
    'Remind me',
    'Select Message',
    'Message commands',
    ...COPIES,
    'Copy Webhook ID',
  ])
  for (const o of [{ perms: MOD }, { siteAdmin: true }]) {
    state(o)
    expect(labels(at(hook))).toEqual([
      'Reply',
      'Forward',
      'Reply in thread',
      'Mark Unread',
      'Remind me',
      'Pin Message',
      'Select Message',
      'Delete Message',
      'Message commands',
      ...COPIES,
      'Copy Webhook ID',
    ])
  }
})

test('the menu opens the automation that posted here for a manager', async () => {
  state({ perms: Perm.ManageAutomations })
  useStore.setState(s => ({
    settings: { ...s.settings, automations: true },
    messages: { ...s.messages, c1: [...s.messages.c1, autoPost] },
  }))
  const calls = recorder()
  expect(labels(at(autoPost))).toContain('Edit automation')
  row(at(autoPost), 'Edit automation')?.action?.()
  await drain()
  expect(calls.find(c => c[0] === 'openDialog')).toEqual([
    'openDialog',
    { kind: 'server_settings', server: 's', section: 'automations', automation: '4' },
  ])
  expect(labels(at(hook))).not.toContain('Edit automation')
  expect(labels(at(by(91, '@auto:x')))).not.toContain('Edit automation')
  useStore.setState(s => ({ settings: { ...s.settings, automations: false } }))
  expect(labels(at(autoPost))).not.toContain('Edit automation')
})

test("an automation's post: no person rows and no webhook id", () => {
  state()
  expect(labels(at(autoPost))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Mark Unread',
    'Remind me',
    'Select Message',
    ...COPIES,
  ])
})

test('a guest with posting off sees copy items only', () => {
  state({ guest: true })
  expect(labels(at(bobs))).toEqual(COPY_ALL)
  expect(labels(at(pinNotice))).toEqual(COPY_ALL.slice(1))
  expect(labels(at(join))).toEqual(COPY_ALL.slice(1))
  expect(labels(at(hook))).toEqual([...COPIES, 'Copy Webhook ID'])
  expect(labels(at(bobPoll))).toEqual(COPY_ALL.slice(1))
  expect(labels(at(blank))).toEqual(COPY_ALL.slice(1))
  state({ guest: true, view: 'd9' })
  expect(labels(at(dmBob))).toEqual(COPY_ALL)
})

test('a guest with posting off has no reply or moderation actions', () => {
  state({ guest: true, thread: root })
  const write =
    /^(Edit|Reply|Forward|Pin|Unpin|Delete|Select|Kick|Ban|Time Out|Change|Remove|Assign|Revoke|Promote|Transfer|Add|Block|Unblock|Close|Reopen)\b/
  for (const t of [at(bobs), at(own), at(bobPoll), inThread(bobReply), inThread(root)])
    expect(labels(t).filter(l => write.test(l))).toEqual([])
  expect(labels(inThread(pollReply))).toEqual(['View Votes', ...COPY_ALL.slice(1)])
})

test('guest replies follow the channel and its participation settings', () => {
  state({ guest: true, thread: root })
  const change = (site: boolean, server: boolean) =>
    useStore.setState(s => ({
      settings: { ...s.settings, guests_enabled: true, guest_chat_enabled: site },
      servers: { ...s.servers, s: { ...s.servers.s, guest_chat: server } },
    }))
  const replies = (t: Target) => labels(t).filter(label => label.startsWith('Reply'))
  change(true, true)
  for (const status of [undefined, 'paused', 'unavailable'] as const) {
    useStore.setState({ guestPosting: status ? { 1: status } : {} })
    expect(replies(at(bobs))).toEqual([])
    expect(replies(inThread(bobReply))).toEqual([])
  }
  useStore.setState({ guestPosting: { 1: 'ready' } })
  expect(replies(at(bobs))).toEqual(['Reply', 'Reply in thread'])
  expect(replies(inThread(bobReply))).toEqual(['Reply'])
  expect(replies(at(pinNotice))).toEqual([])
  expect(replies(at(readOnlyBob, 'c2'))).toEqual([])
  expect(replies(at(dmBob, 'd9'))).toEqual([])
  expect(messageFlags(useStore.getState(), bobs, 'c1').canReact).toBe(false)
  change(false, true)
  expect(replies(at(bobs))).toEqual([])
  change(true, false)
  expect(replies(at(bobs))).toEqual([])
})

test('open channel and thread menus follow a guest posting pause and recovery', () => {
  state({ guest: true, thread: root })
  useStore.setState(s => ({
    guestPosting: { 1: 'ready' },
    settings: { ...s.settings, guests_enabled: true, guest_chat_enabled: true },
    servers: { s: { ...s.servers.s, guest_chat: true } },
  }))
  const openLabels = () => useStore.getState().contextMenu?.items.map(item => item.label)
  for (const target of [at(bobs), inThread(bobReply)]) {
    openActionMenu(10, 10, target)
    expect(openLabels()).toContain('Reply')
    useStore.setState({ guestPosting: { 1: 'paused' } })
    expect(openLabels()).not.toContain('Reply')
    expect(openLabels()).not.toContain('Reply in thread')
    expect(openLabels()).toContain('Copy Text')
    useStore.setState({ guestPosting: { 1: 'ready' } })
    expect(openLabels()).toContain('Reply')
    useStore.getState().closeContextMenu()
  }
})

test('polls: voters, close and reopen', () => {
  state()
  expect(labels(at(bobPoll))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'View Votes',
    ...PERSON,
    'Select Message',
    'Message commands',
    ...COPY_ALL.slice(1),
  ])
  state({ perms: Perm.DeleteMessages })
  expect(labels(at(bobPoll))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    'View Votes',
    'Close Poll',
    ...PERSON,
    'Select Message',
    'Delete Message',
    'Message commands',
    ...COPY_ALL.slice(1),
  ])
  expect(labels(at(anonPoll)).slice(6, 9)).toEqual(['Pin Message', 'Close Poll', 'Add friend'])
  expect(labels(at(expiredPoll)).slice(6, 9)).toEqual(['Pin Message', 'View Votes', 'Reopen Poll'])
  state()
  expect(labels(at(ownClosedPoll))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'View Votes',
    'Reopen Poll',
    'Select Message',
    'Delete Message',
    'Message commands',
    ...COPY_ALL.slice(1),
  ])
  expect(
    items(at(ownClosedPoll))
      .map(i => i.icon)
      .slice(6, 8)
  ).toEqual([Users, LockOpen])
  state({ perms: Perm.DeleteMessages })
  expect(row(at(bobPoll), 'Close Poll')?.icon).toBe(Lock)
})

test('pinned, empty and forwarded messages', () => {
  state({ perms: Perm.DeleteMessages })
  expect(row(at(bobPinned), 'Unpin Message')?.icon).toBe(PinOff)
  expect(labels(at(bobPinned))).not.toContain('Pin Message')
  state()
  expect(labels(at(bobPinned))).not.toContain('Unpin Message')
  expect(labels(at(blank))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    ...PERSON,
    'Select Message',
    'Message commands',
    ...COPY_ALL.slice(1),
  ])
  const fwd = by(20, 'alice', {
    forward: {
      author: user('carol'),
      created_at: T0,
      source_id: 3,
      origin: null,
      dropped: null,
      origin_channel: null,
      origin_channel_id: null,
      origin_server: null,
      origin_server_channel: null,
    },
  })
  useStore.setState(s => ({ messages: { ...s.messages, c1: [...s.messages.c1, fwd] } }))
  expect(labels(at(fwd)).slice(0, 4)).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
  ])
})

test('a forwarded copy opens its original and its server once the viewer may', async () => {
  state()
  const copy = by(60, 'bob', {
    forward: {
      author: user('carol'),
      created_at: T0,
      source_id: 50,
      origin: '#news - Space',
      origin_channel: 'news',
      origin_channel_id: 2,
      origin_server: 'Space',
      dropped: null,
      origin_server_channel: null,
    },
  })
  const fromDm = by(61, 'bob', {
    forward: {
      author: user('carol'),
      created_at: T0,
      source_id: 41,
      origin: 'Direct message',
      origin_dm: true,
      dropped: null,
      origin_channel: null,
      origin_channel_id: null,
      origin_server: null,
      origin_server_channel: null,
    },
  })
  useStore.setState(s => ({ messages: { ...s.messages, c1: [...s.messages.c1, copy, fromDm] } }))
  expect(labels(at(copy)).slice(0, 4)).toEqual([
    'Reply',
    'Forward',
    'Open original message',
    'Open server',
  ])
  expect(row(at(copy), 'Open original message')?.icon).toBe(ExternalLink)
  expect(row(at(copy), 'Open server')?.icon).toBe(Server)
  expect(
    await effects([row(at(copy), 'Open original message')!, row(at(copy), 'Open server')!])
  ).toEqual([
    ['Open original message', [['openForward', copy]]],
    ['Open server', [['openServer', 's']]],
  ])
  expect(labels(at(fromDm))).not.toContain('Open original message')
  const realFetch = globalThis.fetch
  globalThis.fetch = (async () =>
    new Response(
      JSON.stringify({ server: null, channel_id: null, dm_id: 9, thread_root_id: null }),
      { status: 200 }
    )) as unknown as typeof fetch
  try {
    await locateOnce(ctxFor(useStore.getState(), at(fromDm), 'menu').acct, 41)
  } finally {
    globalThis.fetch = realFetch
  }
  expect(labels(at(fromDm)).slice(0, 4)).toEqual([
    'Reply',
    'Forward',
    'Open original message',
    'Reply in thread',
  ])
})

test('friends, blocked people and requests', () => {
  state({ friends: ['bob'] })
  expect(labels(at(bobs)).slice(3, 8)).toEqual([
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Block',
    'Select Message',
  ])
  state({ blocked: ['bob'] })
  expect(
    items(at(bobs))
      .slice(3, 8)
      .map(i => [i.label, i.icon, !!i.danger])
  ).toEqual([
    ['Direct Message', MessageCircle, false],
    ['Mark Unread', Mail, false],
    ['Remind me', AlarmClock, false],
    ['Unblock', UserCheck, false],
    ['Select Message', SquareCheckBig, false],
  ])
  state()
  useStore.setState({
    incomingRequests: paged([{ user: user('bob'), created_at: 1, incoming: true }]),
  })
  expect(labels(at(bobs)).slice(3, 8)).toEqual([
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Block',
    'Select Message',
  ])
  state()
  expect(
    items(at(bobs))
      .slice(6, 8)
      .map(i => [i.icon, !!i.danger])
  ).toEqual([
    [UserPlus, false],
    [UserX, true],
  ])
})

test('the hidden site admin: Ban site-wide on others, in channels and DMs, never on self', () => {
  state({ siteAdmin: true })
  expect(labels(at(carols))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    'Staff notes',
    'Warn',
    'Kick',
    'Revoke Their Invites',
    'Ban from server',
    'Time Out',
    'Promote to Admin',
    'Transfer Admin',
    'Assign Role',
    ...PERSON,
    'Remove backup phrase',
    'Ban site-wide',
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
  expect(labels(at(own))).not.toContain('Ban site-wide')
  expect(labels(at(own))).not.toContain('Remove backup phrase')
  state({ siteAdmin: true, view: 'd9' })
  expect(labels(at(dmBob))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    ...PERSON,
    'Remove backup phrase',
    'Ban site-wide',
    'Select Message',
    ...MESSAGE_TOOLS,
  ])
  state()
  expect(labels(at(carols))).not.toContain('Ban site-wide')
})

test('timed out, read-only and not a member: no edit, reply or pin', () => {
  state({ meTimedOut: true, perms: Perm.DeleteMessages })
  expect(labels(at(bobs))).toEqual([
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    ...PERSON,
    'Select Message',
    ...COPY_ALL,
  ])
  state({ meTimedOut: true, perms: MOD })
  expect(labels(at(own))).toEqual([
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Select Message',
    'Delete Message',
    ...COPY_ALL,
  ])
  state({ notMember: true })
  expect(labels(at(bobs))).toEqual([
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    ...PERSON,
    'Select Message',
    ...COPY_ALL,
  ])
  state({ view: 'c2', perms: Perm.DeleteMessages })
  expect(labels(at(readOnlyBob))).toEqual([
    'Forward',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    ...PERSON,
    'Select Message',
    'Delete Message',
    ...COPY_ALL,
  ])
})

test('a channel that says what you hold decides each action', () => {
  const B = ChannelPermBit
  const seen = B.ViewChannels + B.ReadHistory
  const news = (held: bigint) => {
    state({ view: 'c2', news: seen + held })
    return labels(at(readOnlyBob))
  }
  const rest = [
    'Forward',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    ...PERSON,
    'Select Message',
  ]
  expect(news(0n)).toEqual([...rest, ...COPY_ALL])
  expect(news(B.PinMessages)).toEqual([...rest, ...COPY_ALL])
  expect(news(B.PinMessages + B.SendMessages)).toEqual([
    'Reply',
    'Forward',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    ...PERSON,
    'Select Message',
    ...MESSAGE_TOOLS,
  ])
  expect(news(B.SendMessages + B.StartThreads)).toContain('Reply in thread')
  expect(news(B.SendMessages)).not.toContain('Reply in thread')
  expect(news(Perm.DeleteMessages)).toEqual([...rest, 'Delete Message', ...COPY_ALL])
  expect(news(B.AddReactions)).toEqual([...rest, ...MESSAGE_TOOLS])
  state({ view: 'c2', news: seen + B.AddReactions })
  expect(messageFlags(useStore.getState(), readOnlyBob, 'c2').canReact).toBe(true)
  state({ view: 'c2', news: seen + B.SendMessages })
  expect(messageFlags(useStore.getState(), readOnlyBob, 'c2').canReact).toBe(false)
})

test('in a DM: threads and no moderation', () => {
  state({ view: 'd9' })
  expect(labels(at(dmOwn))).toEqual([
    'Edit Message',
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
  const dmBobRows = [
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    ...PERSON,
    'Select Message',
    ...MESSAGE_TOOLS,
  ]
  expect(labels(at(dmBob))).toEqual(dmBobRows)
  state({ view: 'd9', perms: MOD })
  expect(labels(at(dmBob))).toEqual(dmBobRows)
})

test('in a DM with reports to the site on: Report Message on their messages once they open', async () => {
  state({ view: 'd9' })
  const sealedBob = { ...dmBob, id: 77, content: '', e2ee: {} as NonNullable<Message['e2ee']> }
  useStore.setState(s => ({
    settings: { ...s.settings, instance_reports: true },
    messages: { ...s.messages, d9: [...(s.messages.d9 ?? []), sealedBob] },
  }))
  expect(labels(at(dmBob))).toContain('Report Message')
  expect(labels(at(dmOwn))).not.toContain('Report Message')
  expect(labels(at(sealedBob))).not.toContain('Report Message')
  const opened = { kind: 'ok', text: 'hi', inner: { k: 'msg' }, mismatch: false }
  useStore.setState(s => ({
    e2ee: { ...s.e2ee, shown: { ...s.e2ee.shown, 77: opened as (typeof s.e2ee.shown)[number] } },
  }))
  expect(labels(at(sealedBob))).toContain('Report Message')
  const calls = recorder()
  row(at(dmBob), 'Report Message')?.action?.()
  await drain()
  const dialog = calls.find(c => c[0] === 'openDialog')?.[1] as {
    kind: string
    place: { kind: string; dmId: number }
    about: unknown
  }
  expect(dialog.kind).toBe('report')
  expect([dialog.place.kind, dialog.place.dmId]).toEqual(['hostedDm', 9])
  expect(dialog.about).toEqual({ kind: 'message', id: String(dmBob.id), channel: '9' })
})

test('in a thread: no DM, moderation or pin; the root has no select or delete', () => {
  state({ thread: root })
  expect(labels(inThread(ownReply))).toEqual([
    'Edit Message',
    'Reply',
    'Forward',
    'Remind me',
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
  expect(labels(inThread(bobReply))).toEqual([
    'Reply',
    'Forward',
    'Remind me',
    'Select Message',
    ...PERSON,
    ...MESSAGE_TOOLS,
  ])
  expect(labels(inThread(root))).toEqual([
    'Reply',
    'Forward',
    'Remind me',
    ...PERSON,
    ...MESSAGE_TOOLS,
  ])
  expect(labels(inThread(pollReply))).toEqual([
    'Reply',
    'Forward',
    'Remind me',
    'View Votes',
    'Select Message',
    ...PERSON,
    'Message commands',
    ...COPY_ALL.slice(1),
  ])
  for (const o of [{ perms: MOD }, { siteAdmin: true }]) {
    state({ ...o, thread: root })
    expect(labels(inThread(bobReply))).toEqual([
      'Reply',
      'Forward',
      'Remind me',
      'Select Message',
      'Delete Message',
      ...PERSON,
      ...MESSAGE_TOOLS,
    ])
    expect(labels(inThread(root))).toEqual([
      'Reply',
      'Forward',
      'Remind me',
      ...PERSON,
      ...MESSAGE_TOOLS,
    ])
  }
  state({ thread: root, perms: Perm.DeleteMessages })
  expect(labels(inThread(pollReply)).slice(3, 7)).toEqual([
    'View Votes',
    'Close Poll',
    'Select Message',
    'Delete Message',
  ])
  state({ thread: root, blocked: ['bob'] })
  expect(labels(inThread(bobReply)).slice(4, 5)).toEqual(['Unblock'])
  state({ thread: root, meTimedOut: true })
  expect(labels(inThread(ownReply))).toEqual([
    'Forward',
    'Remind me',
    'Select Message',
    'Delete Message',
    ...COPY_ALL,
  ])
  state({ thread: ownRoot, perms: MOD })
  expect(labels(inThread(ownRoot, 36))).toEqual([
    'Edit Message',
    'Reply',
    'Forward',
    'Remind me',
    ...MESSAGE_TOOLS,
  ])
  state({ thread: root, perms: MOD })
  expect(labels(at(root))).toEqual([
    'Reply',
    'Forward',
    'Reply in thread',
    'Direct Message',
    'Mark Unread',
    'Remind me',
    'Pin Message',
    'Staff notes',
    'Warn',
    'Kick',
    'Ban from server',
    'Time Out',
    'Assign Role',
    ...PERSON,
    'Select Message',
    'Delete Message',
    ...MESSAGE_TOOLS,
  ])
})

test('the embed menu: its link, then remove, the banner when it has one, all', () => {
  const embedAt = (m: Message, ord: number, banner: boolean): Target => ({
    kind: 'embed',
    message: m,
    ord,
    banner,
  })
  state()
  expect(items(embedAt(withEmbeds, 1, true)).map(i => [i.label, !!i.danger])).toEqual([
    ['Copy Link', false],
    ['Open Link', false],
    ['Remove embed', true],
    ['Remove banner', true],
    ['Remove all embeds', true],
  ])
  const link = ['Copy Link', 'Open Link']
  expect(labels(embedAt(withEmbeds, 2, false))).toEqual([
    ...link,
    'Remove embed',
    'Remove all embeds',
  ])
  expect(labels(embedAt(bobEmbed, 1, true))).toEqual(link)
  state({ perms: Perm.DeleteMessages })
  expect(labels(embedAt(bobEmbed, 1, true))).toEqual([
    ...link,
    'Remove embed',
    'Remove banner',
    'Remove all embeds',
  ])
  state({ guest: true })
  expect(labels(embedAt(withEmbeds, 1, true))).toEqual(link)
  const gif = {
    ...withEmbeds,
    embeds: withEmbeds.embeds.map(e => (e.ord === 1 ? { ...e, media_kind: 'gif' as const } : e)),
  }
  expect(labels(embedAt(gif, 1, true))[0]).toBe('Copy GIF Link')
  const video = {
    ...withEmbeds,
    embeds: withEmbeds.embeds.map(e => ({ ...e, video: { url: 'proxy', looping: false } })),
  }
  let saves = 0
  const clip: Target = {
    kind: 'embed',
    message: video,
    ord: 1,
    banner: true,
    download: () => {
      saves += 1
    },
  }
  expect(labels(clip)).toEqual(['Copy Video Link', 'Open Link', 'Download'])
  items(clip)
    .find(i => i.label === 'Download')
    ?.action?.()
  expect(saves).toBe(1)

  const removed: number[] = []
  const card = (remove: boolean): Target => ({
    kind: 'rich_embed',
    url: 'https://card.example/',
    remove: remove ? () => void removed.push(1) : null,
  })
  expect(labels(card(false))).toEqual(['Copy Link'])
  expect(labels(card(true))).toEqual(['Copy Link', 'Remove embed'])
  expect(labels({ kind: 'rich_embed', url: null, remove: null })).toEqual([])
})

test('the timestamp menu copies the token as written, under the full date', () => {
  state({ guest: true })
  const stamp: Target = { kind: 'timestamp', ts: T0 * 1000, token: '<t:1700000000:R>' }
  expect(items(stamp).map(i => [i.label, i.icon])).toEqual([['Copy Timestamp', Clock]])
  openActionMenu(1, 1, stamp, { header: 'full date' })
  const opened = useStore.getState().contextMenu
  expect([opened?.items.length, opened?.header]).toEqual([1, 'full date'])
})

test('a link in a message has its own menu: open and copy, never in the palette', () => {
  state({ guest: false })
  const link: Target = { kind: 'link', href: 'https://evil.example/x', label: null, own: false }
  expect(items(link).map(i => [i.label, i.icon])).toEqual([
    ['Open Link', ExternalLink],
    ['Copy Link', Link],
  ])
  const ids = new Set(paletteCommands(paletteCtx(useStore.getState())).map(r => r.id))
  expect(['link_open', 'link_copy'].filter(id => ids.has(id))).toEqual([])
})

const entry = (unread: boolean, friends = false): InboxEntry => ({
  key: 'n:1',
  adapter: 'instance',
  id: 1,
  created_at: T0,
  unread,
  kind: 'mention',
  actor: user('bob'),
  emoji: null,
  role: null,
  where: friends
    ? { kind: 'friends' }
    : { kind: 'channel', server: 's', serverName: 'Space', channel: 'general', thread: false },
  content: 'hi',
  media: null,
  mediaSpoiler: false,
  raw: null,
})

test('an inbox row: jump or open friends, and mark as read while unread', async () => {
  state()
  const done: string[] = []
  const at = (e: InboxEntry): Target => ({
    kind: 'inbox',
    entry: e,
    open: () => void done.push(`open ${e.key}`),
    read: () => void done.push(`read ${e.key}`),
  })
  expect(items(at(entry(true))).map(i => [i.label, i.icon])).toEqual([
    ['Jump to message', ExternalLink],
    ['Mark as read', Check],
  ])
  expect(labels(at(entry(false)))).toEqual(['Jump to message'])
  expect(labels(at(entry(true, true)))).toEqual(['Open friends', 'Mark as read'])
  for (const i of items(at(entry(true, true)))) i.action?.()
  await drain()
  expect(done).toEqual(['open n:1', 'read n:1'])
})

test('inbox filing actions share the keyboard and long-press target', async () => {
  state()
  const done: string[] = []
  const target: Target = {
    kind: 'inbox',
    entry: entry(false),
    open: () => {},
    read: () => {},
    organize: {
      starred: true,
      archived: true,
      spam: false,
      star: () => void done.push('star'),
      archive: () => void done.push('archive'),
      file: () => void done.push('file'),
      quarantine: () => void done.push('spam'),
      from: () => void done.push('from'),
      rule: () => void done.push('rule'),
    },
  }
  expect(labels(target)).toEqual([
    'Jump to message',
    'Remove star',
    'Return to inbox',
    'Move to folder',
    'Move to spam',
    'Filter by sender',
    'Create rule for sender',
  ])
  for (const i of items(target)) i.action?.()
  await drain()
  expect(done).toEqual(['star', 'archive', 'file', 'spam', 'from', 'rule'])
})

test('icons of the message rows', () => {
  state({ perms: Perm.DeleteMessages })
  expect(items(at(own)).map(i => [i.label, i.icon, !!i.danger])).toEqual([
    ['Edit Message', Pencil, false],
    ['Reply', Reply, false],
    ['Forward', Forward, false],
    ['Reply in thread', MessageSquareText, false],
    ['Direct Message', MessageCircle, false],
    ['Mark Unread', Mail, false],
    ['Remind me', AlarmClock, false],
    ['Pin Message', Pin, false],
    ['Select Message', SquareCheckBig, false],
    ['Delete Message', Trash2, true],
    ['Message commands', Command, false],
    ['Copy Text', Copy, false],
    ['Copy Message Link', Link, false],
    ['Copy Timestamp', Clock, false],
    ['Copy Message ID', Hash, false],
    ['Copy User ID', AtSign, false],
  ])
  expect(row(at(hook), 'Copy Webhook ID')?.icon).toBe(AtSign)
})

const KICK = 'Kick this member? They are removed from the server but can join again.'
const DELETE =
  'Delete this message for everyone? Hold Shift while clicking the trash icon to skip this.'
const bobRef = user('bob', { display_name: 'Bobby' })

test('each message row runs its action', async () => {
  state({ perms: MOD })
  // Remind me asks the instance; reminders.test.ts and the reminder actions cover it.
  const rows = items(at(bobs)).filter(r => r.label !== 'Remind me')
  expect(await effects(rows)).toEqual([
    ['Reply', [['startReply', 'c1', bobs]]],
    ['Forward', [['copyForward', bobs]]],
    ['Reply in thread', [['openThread', bobs]]],
    ['Direct Message', [['startDm', 'bob']]],
    ['Mark Unread', [['markUnread', 'c1', bobs]]],
    ['Pin Message', [['pinMessage', 11]]],
    [
      'Staff notes',
      [['openDialog', { kind: 'member_notes', place: here(), who: 'bob', warn: false }]],
    ],
    ['Warn', [['openDialog', { kind: 'member_notes', place: here(), who: 'bob', warn: true }]]],
    [
      'Kick',
      [
        ['askConfirm', 'Kick Member', KICK, 'Kick'],
        ['kickMember', 's', 'bob'],
      ],
    ],
    ['Ban from server', [['openDialog', { kind: 'ban', place: here(), who: 'bob' }]]],
    ['Time Out', [['openDialog', { kind: 'timeout', place: here(), who: 'bob', known: bobRef }]]],
    ['Assign r1', [['assignRole', 's', 1, 'bob']]],
    ['Assign Moderator', [['assignRole', 's', 2, 'bob']]],
    ['Remove Helper', [['unassignRole', 's', 3, 'bob']]],
    ['Add friend', [['askAddFriends', ['bob']]]],
    ['Block', [['askBlock', bobRef]]],
    ['Select Message', [['startSelection', 'c1', bobs]]],
    [
      'Delete Message',
      [
        ['askConfirm', 'Delete Message', DELETE, 'Delete'],
        ['deleteMessage', 11],
      ],
    ],
    ['Reply to this message', [['openHereRequest', 'here_reply']]],
    ['React to this message', [['openHereRequest', 'here_react']]],
    ['Pin this message', [['openHereRequest', 'here_pin']]],
    ['Start a thread', [['openHereRequest', 'here_thread']]],
    ['Copy Text', [['copy', 'm11']]],
    [
      'Copy Message Link',
      [
        ['copyPlaceClip', '/s/s/1/11/', bobs, undefined],
        ['copy', 'https://x.test/s/s/1/11/'],
      ],
    ],
    ['Copy Timestamp', [['copy', `<t:${T0 + 11}:F>`]]],
    ['Copy Message ID', [['copy', '11']]],
    ['Copy User ID', [['copy', 'bob']]],
  ])
  state({ perms: MOD })
  expect(await effects(items(at(own)).slice(0, 1))).toEqual([
    ['Edit Message', [['startEdit', 'c1', own]]],
  ])
  expect(await effects([row(at(bobPinned), 'Unpin Message')!])).toEqual([
    ['Unpin Message', [['unpinMessage', 18]]],
  ])
  expect(await effects(items(at(bobPoll)).slice(7, 9))).toEqual([
    ['View Votes', [['openDialog', { kind: 'poll_voters', message: bobPoll }]]],
    ['Close Poll', [['closePoll', 16]]],
  ])
  expect(await effects([row(at(expiredPoll), 'Reopen Poll')!])).toEqual([
    ['Reopen Poll', [['reopenPoll', 22]]],
  ])
  expect(await effects([row(at(hook), 'Copy Webhook ID')!])).toEqual([
    ['Copy Webhook ID', [['copy', '7']]],
  ])
  state({ perms: MOD, bobTimedOut: true })
  expect(await effects([row(at(bobs), 'Remove Timeout')!])).toEqual([
    ['Remove Timeout', [['removeTimeout', 's', 'bob']]],
  ])
  state({ siteAdmin: true, view: 'd9', blocked: ['bob'] })
  expect(
    await effects(
      ['Unblock', 'Remove backup phrase', 'Ban site-wide'].map(label => row(at(dmBob), label)!)
    )
  ).toEqual([
    ['Unblock', [['unblockUser', 'bob', 'Bobby']]],
    ['Remove backup phrase', [['openDialog', { kind: 'remove_phrase_confirm', username: 'bob' }]]],
    ['Ban site-wide', [['openDialog', { kind: 'ban_confirm', username: 'bob' }]]],
  ])
  expect(await effects([row(at(dmBob), 'Copy Message Link')!])).toEqual([
    [
      'Copy Message Link',
      [
        ['copyPlaceClip', '/dm/9/41/', dmBob, undefined],
        ['copy', 'https://x.test/dm/9/41/'],
      ],
    ],
  ])
  state({ thread: root })
  expect(await effects(items(inThread(ownReply)).slice(0, 2))).toEqual([
    ['Edit Message', [['startEdit', 't30', ownReply]]],
    ['Reply', [['startReply', 't30', ownReply]]],
  ])
  expect(await effects([row(inThread(ownReply), 'Select Message')!])).toEqual([
    ['Select Message', [['startSelection', 't30', ownReply]]],
  ])
  expect(await effects([row(inThread(ownReply), 'Copy Message Link')!])).toEqual([
    [
      'Copy Message Link',
      [
        ['copyPlaceClip', '/s/s/1/t/30/31/', ownReply, undefined],
        ['copy', 'https://x.test/s/s/1/t/30/31/'],
      ],
    ],
  ])
})

test('each embed and timestamp row runs its action', async () => {
  state()
  const t: Target = { kind: 'embed', message: withEmbeds, ord: 1, banner: true }
  expect(await effects(items(t))).toEqual([
    ['Copy Link', [['copy', 'https://e1.com']]],
    ['Open Link', [['openDialog', { href: 'https://e1.com', kind: 'external_link', label: null }]]],
    ['Remove embed', [['deleteEmbed', 34, 1, false]]],
    ['Remove banner', [['deleteEmbed', 34, 1, true]]],
    ['Remove all embeds', [['setPreviewsHidden', 34, true]]],
  ])
  state({ guest: true })
  expect(
    await effects(items({ kind: 'timestamp', ts: T0 * 1000, token: '<t:1700000000>' }))
  ).toEqual([['Copy Timestamp', [['copy', '<t:1700000000>']]]])
})

test('message rights follow membership and channel permissions', () => {
  const rights = (m: Message, list = listOf(m)) => {
    const f = messageFlags(useStore.getState(), m, list)
    return {
      react: f.canReact,
      edit: f.canEdit,
      quote: f.canReply,
      thread: f.thread !== null,
      forward: f.canForward,
      delete: f.canDelete,
      pin: f.canPin,
    }
  }
  state()
  expect(rights(own)).toEqual({
    react: true,
    edit: true,
    quote: true,
    thread: true,
    forward: true,
    delete: true,
    pin: false,
  })
  expect(rights(bobs)).toMatchObject({ react: true, edit: false, delete: false, pin: false })
  expect(rights(pinNotice)).toMatchObject({ react: true, quote: false, forward: false })
  state({ perms: Perm.DeleteMessages })
  expect(rights(bobs)).toMatchObject({ delete: true, pin: true })
  expect(rights(root, 't30')).toMatchObject({ delete: false, pin: false })
  expect(messageFlags(useStore.getState(), root, 't30').canTrim).toBe(true)
  state({ meTimedOut: true, perms: Perm.DeleteMessages })
  expect(rights(own)).toMatchObject({ react: false, edit: false, forward: true, pin: false })
  state({ view: 'c2' })
  expect(rights(readOnlyBob)).toMatchObject({ react: false, quote: false, forward: true })
  state({ notMember: true })
  expect(rights(bobs)).toMatchObject({ react: false, pin: false })
  state({ view: 'd9' })
  expect(rights(dmBob)).toMatchObject({ react: true, quote: true, pin: true, delete: false })
  state({ guest: true })
  expect(rights(own)).toEqual({
    react: false,
    edit: false,
    quote: false,
    thread: false,
    forward: false,
    delete: false,
    pin: false,
  })
})

test('a message deleted while its menu is open runs nothing and says so', async () => {
  state({ perms: MOD })
  const rows = items(at(bobs))
  const calls = recorder()
  useStore.setState(s => ({
    messages: { ...s.messages, c1: s.messages.c1.filter(m => m !== bobs) },
  }))
  for (const label of ['Pin Message', 'Copy Text', 'Kick', 'Delete Message']) {
    rows.find(i => i.label === label)?.action?.()
    await drain()
  }
  expect(calls).toEqual(Array(4).fill(['showToast', "That's no longer available"]))
  state({ perms: MOD })
  const kick = row(at(bobs), 'Kick')!
  const later = recorder()
  useStore.setState({
    memberInfo: { s: { zed: null, bob: null } },
    members: { s: paged([member('alice', { role_ids: [1] })]) },
  })
  kick.action?.()
  await drain()
  expect(later).toEqual([['showToast', "That's no longer available"]])
})

test('a thread root carries its thread key while its panel is open, and is gone once deleted', () => {
  state({ thread: root })
  const c = ctxFor(useStore.getState(), inThread(root), 'menu')
  expect([c.list, c.server, c.channel?.id, c.member?.username]).toEqual(['t30', 's', 1, 'bob'])
  expect(refreshCtx(c)?.message?.id).toBe(30)
  useStore.setState(s => {
    const { t30: _gone, ...rest } = s.messages
    return { panel: null, messages: { ...rest, c1: rest.c1.filter(m => m.id !== 30) } }
  })
  expect(refreshCtx(c)).toBeNull()
})

test('an embed is gone with its message or once removed; its banner once removed', () => {
  state()
  const c = ctxFor(
    useStore.getState(),
    { kind: 'embed', message: withEmbeds, ord: 1, banner: true },
    'menu'
  )
  expect([c.list, c.message?.id, c.server]).toEqual(['c1', 34, 's'])
  const patch = (embeds: Message['embeds']) =>
    useStore.setState(s => ({
      messages: {
        ...s.messages,
        c1: s.messages.c1.map(m => (m.id === 34 ? { ...m, embeds } : m)),
      },
    }))
  patch([{ ...withEmbeds.embeds[0], banner_removed: true }, withEmbeds.embeds[1]])
  expect(refreshCtx(c)?.target).toMatchObject({ kind: 'embed', ord: 1, banner: false })
  patch([withEmbeds.embeds[1]])
  expect(refreshCtx(c)).toBeNull()
  state()
  useStore.setState(s => ({
    messages: { ...s.messages, c1: s.messages.c1.filter(m => m.id !== 34) },
  }))
  expect(refreshCtx(c)).toBeNull()
})

test('message, embed, timestamp and inbox actions stay out of the palette', () => {
  state({ siteAdmin: true, perms: MOD, thread: root })
  useStore.setState({ selection: null })
  const ids = new Set(paletteCommands(paletteCtx(useStore.getState())).map(r => r.id))
  const added = allActions()
    .map(a => a.id)
    .filter(id => /^(message|poll|embed|timestamp|inbox)_/.test(id))
  expect(added).toContain('message_pause_guest')
  expect(added).toContain('message_previews')
  expect(added).toContain('message_publish')
  expect(added).toContain('message_unpublish')
  expect(added).toContain('message_unfollow_source')
  expect(added.filter(id => id.startsWith('inbox_')).sort()).toEqual([
    'inbox_archive',
    'inbox_mark_read',
    'inbox_move',
    'inbox_open',
    'inbox_quarantine',
    'inbox_rule',
    'inbox_sender',
    'inbox_star',
    'inbox_trash',
  ])
  expect(added).toContain('message_edit_automation')
  expect(added).toContain('message_snippet')
  expect(added.length).toBe(43)
  expect(added.filter(id => ids.has(id))).toEqual([])
})

test('message actions are message scope; each joins its own target kind', () => {
  const byId = Object.fromEntries(allActions().map(a => [a.id, a]))
  const kinds = (prefix: RegExp) =>
    [
      ...new Set(
        allActions()
          .filter(a => prefix.test(a.id))
          .flatMap(a => [a.scope, ...(a.targets ?? [])])
      ),
    ].sort()
  expect(kinds(/^message_/)).toEqual(['message', 'p2p_message', 'p2p_pin_line'])
  expect(kinds(/^poll_/)).toEqual(['message', 'p2p_message'])
  expect(kinds(/^embed_/)).toEqual(['embed', 'message'])
  expect(kinds(/^timestamp_/)).toEqual(['message', 'timestamp'])
  expect(kinds(/^inbox_/)).toEqual(['inbox', 'message'])
  for (const id of ['member_dm', 'member_kick', 'member_roles', 'member_copy_id'])
    expect(byId[id].targets).toEqual(['member', 'message', 'p2p_member'])
  for (const id of ['member_friend_add', 'member_unblock'])
    expect(byId[id].targets).toEqual(['member', 'dm', 'message'])
  expect(byId.member_block.targets).toEqual(['member', 'dm', 'message', 'p2p_contact'])
  for (const id of ['friend_message', 'request_accept'])
    expect(byId[id].targets).toEqual(['member', 'p2p_contact'])
  for (const id of ['friend_remove', 'request_cancel']) expect(byId[id].targets).toEqual(['member'])
  expect(byId.admin_ban_site_wide.targets).toEqual(['member', 'message'])
})

test('runAction on a message target re-checks on fresh state', async () => {
  state({ perms: Perm.DeleteMessages })
  const calls = recorder()
  const c = ctxFor(useStore.getState(), at(bobs), 'menu')
  useStore.setState({ me: me('alice', { servers: [] }) })
  expect(await runAction('message_pin', c)).toBe(false)
  expect(calls).toEqual([['showToast', "That's no longer available"]])
})

test('publishing is available on eligible announcement rows for their author and moderators', () => {
  const news = (on: boolean, posts = true) =>
    useStore.setState(s => ({
      servers: {
        ...s.servers,
        s: {
          ...s.servers.s,
          channels: s.servers.s.channels.map(c =>
            c.id === 1 ? { ...c, announcement: on, member_posts: posts } : c
          ),
        },
      },
      settings: { ...s.settings, following: true },
    }))
  state()
  expect(labels(at(own))).not.toContain('Publish')
  news(true)
  expect(labels(at(own))).toContain('Publish')
  expect(labels(at(bobs))).not.toContain('Publish')
  expect(labels(at(ownReply))).not.toContain('Publish')
  expect(labels(at(pinNotice))).not.toContain('Publish')
  expect(labels(at(dmOwn))).not.toContain('Publish')
  expect(labels(at({ ...own, published_at: T0 }))).toContain('Unpublish')
  news(true, false)
  expect(labels(at(own))).not.toContain('Publish')
  state({ perms: Perm.DeleteMessages })
  news(true, false)
  expect(labels(at(bobs))).toContain('Publish')
  expect(labels(at(hook))).toContain('Publish')
  state({ perms: Perm.DeleteMessages, meTimedOut: true })
  news(true)
  expect(labels(at(bobs))).not.toContain('Publish')
  state({ guest: true })
  news(true)
  expect(labels(at(own))).not.toContain('Publish')
})

test('a P2P message menu is the hosted one, apart from the rows only P2P has', () => {
  const onPeer = allActions().filter(a => a.targets?.includes('p2p_message'))
  const own = onPeer.filter(a => !a.targets?.includes('message')).map(a => a.id)
  for (const id of ['p2p_message_file', 'p2p_message_files', 'p2p_message_forward'])
    expect(own).toContain(id)
  expect(own.filter(id => /_(reply|edit|pin|unpin|delete|thread|copy_\w+)$/.test(id))).toEqual([])
  const shared = onPeer.filter(a => a.targets?.includes('message')).map(a => a.id)
  for (const id of [
    'message_edit',
    'message_edit_automation',
    'message_reply',
    'message_thread',
    'message_pin',
    'message_unpin',
    'message_mark_unread',
    'message_select',
    'message_delete',
    'message_report',
    'message_pause_guest',
    'message_copy_text',
    'message_copy_link',
    'message_copy_timestamp',
    'message_copy_id',
    'poll_voters',
    'poll_close',
    'poll_reopen',
  ])
    expect(shared).toContain(id)
})
