import { beforeAll, expect, test } from 'bun:test'
import type { ReactNode } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { MessageText, ServerBody } from '../../components/remote/chat'
import { PollCard } from '../../components/poll_card'
import { PartnerRow, shareContext } from '../../components/remote/partners'
import { JoinForm, JoinHere, Membership } from '../../components/remote/servers'
import { AcceptanceForm } from '../../components/remote/settings'
import { registerAppActions } from '../actions'
import { paletteCtx } from '../actions/ctx'
import { actionById, isAvailable, runAction } from '../actions/registry'
import { writeJson } from '../api/masks'
import { sendTo } from '../asks'
import { CAN_ALL } from '../channel_perms'
import { remotePoll } from '../remote/polls'
import { AccountProvider } from '../client/react'
import { parseInviteAt } from '../invite'
import {
  joinDisabled,
  joinRemote,
  joinRequest,
  leaveRemote,
  memberPage,
  membershipPage,
  membershipRevision,
  messagePage,
  pastedJoin,
  placeKey,
  remoteUsername,
  sendMessage,
  serverHost,
  stateLine,
  supportsRemote,
  type Join,
} from '../remote/servers'
import { ChannelPermBit, type Poll } from '../types'
import { viewingKey } from '../viewing'
import { member, msg, serverAnswer, textChannel, user } from './fixtures'
import { testAccount } from './test_account'

beforeAll(registerAppActions)

const home = 'instance.test'
const host = 'chat.b.test:8443'
const place = { host, server: 'club' }
const invite: Join = { ...place, credential: 'code', value: 'abc-123' }
const noop = () => {}
function session() {
  const account = testAccount('alice')
  const state = account.store.getInitialState()
  const settings = { ...state.settings, fed: true, fed_servers_out: 'any' as const }
  Object.assign(state, { settings, instanceHost: home })
  account.store.setState({ settings, instanceHost: home })
  return account
}

const render = (account: ReturnType<typeof session>, child: ReactNode) =>
  renderToStaticMarkup(<AccountProvider session={account}>{child}</AccountProvider>)

test('remote server keys preserve non-default HTTPS ports', () => {
  expect(serverHost('  CHAT.B.TEST.:8443 ')).toBe(host)
  expect(serverHost('CHAT.B.TEST:443')).toBe('chat.b.test')
  for (const bad of [
    '',
    'https://chat.b.test',
    'chat.b.test:0',
    'chat.b.test:',
    'chat.b.test:70000',
    'chat.b.test/a',
    't@chat.b.test',
    '[::1]',
    '127.0.0.1',
  ])
    expect(serverHost(bad)).toBeNull()
  expect(placeKey(place)).not.toEqual(placeKey({ ...place, host: 'chat.b.test' }))
  expect(remoteUsername('alice', host)).toBe('alice@' + host)
  expect(remoteUsername('alice@instance.test', host)).toBe('alice@instance.test')
})

test('pasting a link preserves only the selected credential and will not relay a local or HTTP invite', () => {
  expect(pastedJoin('https://' + host + '/invite/Club/#password=space%20here', home)).toEqual({
    ...place,
    credential: 'password',
    value: 'space here',
  })
  expect(pastedJoin('https://' + host + '/i/abc-123/', home)).toEqual({ ...invite, server: '' })
  expect(pastedJoin('https://' + host + '/invite/club/', home)).toEqual({
    ...place,
    credential: 'open',
    value: '',
  })
  expect(pastedJoin('https://' + home + '/invite/club/', home)).toBeNull()
  expect(pastedJoin('http://' + host + '/invite/club/', home)).toBeNull()
  expect(pastedJoin('https://other@' + host + '/invite/club/', home)).toBeNull()
  const signal = new AbortController().signal
  for (const server of ['', '..', 'a/b', 'a\\b'])
    expect(() => joinRequest({ ...invite, server }, home, signal)).toThrow()
  expect(() => joinRequest({ ...invite, host: home }, home, signal)).toThrow()
})

test('palette and account checks distinguish an old instance, guests, site settings and the current profile', async () => {
  const account = session()
  const store = account.store
  const ctx = () => paletteCtx(store.getState(), account)
  const action = actionById('remote_servers')!
  expect(isAvailable(action, ctx())).toBe(true)
  await runAction('remote_servers', ctx())
  expect(store.getState().activeDialog?.kind).toBe('remote_servers')
  const settings = store.getState().settings
  store.setState({ settings: { ...settings, fed_servers_out: 'off' } })
  expect(joinDisabled(store.getState())).toContain('this site')
  // A blocked user still needs the list to leave.
  expect(isAvailable(action, ctx())).toBe(true)
  store.setState({
    settings,
    accountRules: {
      username: 'alice',
      session: account.lifetime.sessionMark(),
      value: {
        values: { join_remote_servers: false },
        restricted: ['join_remote_servers'],
        label: 'Restricted',
        message: 'Restricted account',
        unenforceable: [],
        listed: { count: 0, items: [], more: false },
        auto_join: { count: 0, items: [], more: false },
        rev: 1,
      },
    },
  })
  expect(joinDisabled(store.getState())).toContain('your account')
  await expect(joinRemote(account, invite)).rejects.toThrow('your account')
  account.lifetime.endSession()
  expect(joinDisabled(store.getState())).toBeNull()
  store.setState({ guest: true })
  expect(isAvailable(action, ctx())).toBe(false)
  store.setState({ guest: false, settings: { ...settings, fed_servers_out: undefined } })
  expect(supportsRemote(store.getState())).toBe(false)
})

test('the account relays only one credential and joining or leaving refreshes its own rail', async () => {
  const a = session()
  const b = session()
  const updated = membershipRevision(a.lifetime.sessionMark())
  const other = membershipRevision(b.lifetime.sessionMark())
  const calls: unknown[] = []
  a.api.call = (async (_: unknown, args: unknown) => {
    calls.push(args)
    return { name: 'club' }
  }) as typeof a.api.call
  expect(await joinRemote(a, invite)).toEqual(place)
  expect(await joinRemote(a, { ...invite, credential: 'password' })).toEqual(place)
  expect(await joinRemote(a, { ...invite, credential: 'open' })).toEqual(place)
  await leaveRemote(a, place)
  const options = { path: { host, name: 'club' }, signal: a.lifetime.sessionMark() }
  expect(calls).toEqual([
    { ...options, body: { code: invite.value } },
    { ...options, body: { password: invite.value } },
    { ...options, body: {} },
    options,
  ])
  expect(updated.get()).toBe(4)
  expect(other.get()).toBe(0)
})

test('a stale join cannot refresh a new session, and an answer for a different server is refused', async () => {
  const account = session()
  const late = Promise.withResolvers<{ name: string }>()
  account.api.call = (() => late.promise) as typeof account.api.call
  const signal = account.lifetime.sessionMark()
  const pending = joinRemote(account, invite)
  account.lifetime.endSession()
  late.resolve({ name: 'another' })
  await expect(pending).rejects.toThrow('different server')
  expect(membershipRevision(signal).get()).toBe(0)
  expect(membershipRevision(account.lifetime.sessionMark()).get()).toBe(0)
})

test('the membership cursor stays opaque and member pages use offsets on their own host', async () => {
  const account = session()
  const signal = account.lifetime.sessionMark()
  const requests: unknown[] = []
  account.api.call = (async (_: unknown, args: unknown) => {
    requests.push(args)
    return requests.length === 1
      ? { items: [], next: null }
      : Array.from({ length: 50 }, (_, n) => member('m' + n))
  }) as typeof account.api.call
  await sendTo(account, membershipPage('cursor/token', signal))
  const next = await sendTo(account, memberPage(place, '50', signal))
  expect(next.next).toBe('100')
  expect(requests).toEqual([
    { query: { cursor: 'cursor/token' }, signal },
    { path: { host, name: 'club' }, query: { offset: 50, limit: 50 }, signal },
  ])
})

test('the generated relay client keeps the host in the path, paging in the query and credentials in the body', async () => {
  const a = session()
  const routes: unknown[] = []
  a.api.send = async (method, path, body) => {
    routes.push([method, path, body])
    const answer = path.endsWith('/join')
      ? serverAnswer('club')
      : path.endsWith('/members/@me')
        ? { ok: true }
        : []
    return new Response(writeJson(answer), { headers: { 'Content-Type': 'application/json' } })
  }
  const signal = a.lifetime.sessionMark()
  await joinRemote(a, invite)
  await sendTo(a, messagePage(host, 10, null, '123', signal))
  await sendTo(a, messagePage(host, 10, null, null, signal, true))
  await sendTo(a, messagePage(host, 10, 41, '46', signal))
  await leaveRemote(a, place)
  expect(routes).toEqual([
    ['POST', '/remote/chat.b.test%3A8443/servers/club/join', { code: invite.value }],
    ['GET', '/remote/chat.b.test%3A8443/channels/10/messages?limit=50&before=123', undefined],
    ['GET', '/remote/chat.b.test%3A8443/channels/10/pins', undefined],
    ['GET', '/remote/chat.b.test%3A8443/messages/41/thread?limit=50&before=46', undefined],
    ['DELETE', '/remote/chat.b.test%3A8443/servers/club/members/@me', undefined],
  ])
})

test('message pages use the oldest id and reject messages from another channel or a DM', async () => {
  const account = session()
  const signal = account.lifetime.sessionMark()
  const requests: unknown[] = []
  let answer = Array.from({ length: 50 }, (_, n) => msg(21 + n))
  account.api.call = (async (_: unknown, args: unknown) => {
    requests.push(args)
    return answer
  }) as typeof account.api.call
  const page = await sendTo(account, messagePage(host, 1, null, '71', signal))
  expect(page.items[0].id).toBe(70)
  expect(page.next).toBe('21')
  answer = [msg(1, { channel_id: 2 })]
  await expect(sendTo(account, messagePage(host, 1, null, null, signal))).rejects.toThrow(
    'different channel'
  )
  answer = [msg(1, { dm_id: 2 })]
  await expect(sendTo(account, messagePage(host, 1, null, null, signal))).rejects.toThrow(
    'different channel'
  )
  await sendTo(account, sendMessage(host, 1, 39, 'thread reply', signal))
  expect(requests[0]).toEqual({ path: { host, id: 1 }, query: { before: 71, limit: 50 }, signal })
  expect(requests[3]).toEqual({ path: { host, id: 39 }, body: { content: 'thread reply' }, signal })
})

test('remote pins keep holder order without a second page or cross-channel messages', async () => {
  const account = session()
  const signal = account.lifetime.sessionMark()
  const answers = Array.from({ length: 50 }, (_, i) => msg(i + 1))
  account.api.call = (async (_: unknown, args: unknown) => {
    expect(args).toEqual({ path: { host, id: 1 }, signal })
    return answers
  }) as typeof account.api.call
  const request = messagePage(host, 1, null, null, signal, true)
  const pins = await sendTo(account, request)
  expect(pins.next).toBeNull()
  expect(pins.items.map(m => m.id)).toEqual(answers.map(m => m.id))
  answers.push(msg(60, { channel_id: 2 }))
  await expect(sendTo(account, request)).rejects.toThrow('different channel')
})

test('a remote poll routes actions to its holder and drops replies after sign-out', async () => {
  const account = session()
  const poll: Poll = {
    kind: 'single',
    question: 'Lunch?',
    anonymous: false,
    show_results: 'always',
    options: [
      { id: 1, text: 'Soup', emoji: null },
      { id: 2, text: 'Salad', emoji: null },
    ],
    min_choices: 1,
    max_choices: 1,
    allow_change: true,
    allow_add: false,
    closed: false,
    closes_at: null,
    scale: null,
    voters: 0,
    results: null,
    mine: null,
  }
  const message = msg(51, { kind: 'poll', content: poll.question, poll })
  const changes: Poll[] = []
  const actions = remotePoll(account, host, message, CAN_ALL, false, p => changes.push(p))
  const renderPoll = render(account, <PollCard m={message} source={actions} canVote />)
  expect(renderPoll).toContain('Lunch?')
  expect(renderPoll).toContain('Salad')
  expect(actions.me).toBeNull()
  const late = Promise.withResolvers<Poll>()
  const requests: unknown[] = []
  account.api.call = (async (_: unknown, args: unknown) => {
    requests.push(args)
    if (requests.length === 1) return { ...poll, mine: [2] }
    if (requests.length === 2)
      return { items: [{ user: user('ben', { avatar_image: 'avatar' }), voted_at: 1 }], next: null }
    return late.promise
  }) as typeof account.api.call
  const signal = account.lifetime.sessionMark()
  expect(await actions.vote([2])).toBeNull()
  expect(changes[0].mine).toEqual([2])
  expect(requests[0]).toEqual({ path: { host, id: 51 }, body: { options: [2] }, signal })
  const page = await actions.voters(null, 'next')
  expect(page.items[0].user.username).toBe('ben@' + host)
  expect(page.items[0].user.avatar_image).toBeNull()
  const pending = actions.retract()
  account.lifetime.endSession()
  late.resolve(poll)
  expect(await pending).toContain('unavailable')
  expect(changes).toHaveLength(1)
})

test('remote channels ask for viewing consent separately on each holder', async () => {
  const account = session()
  const channel = { ...textChannel(1), sensitive: true }
  const detail = serverAnswer('club', { channels: [channel] })
  const markup = (address: string) =>
    render(account, <ServerBody place={{ host: address, server: 'club' }} detail={detail} />)
  const prompts = account.viewing.registerPromptHost()!
  const target = {
    kind: 'channel' as const,
    name: 'c1',
    sensitive: true,
    key: viewingKey('alice', ['remote', host, 'club', 1], account.conn),
  }
  const local = { ...target, key: viewingKey('alice', ['instance', 'club', 1], account.conn) }
  async function allow(t: typeof target) {
    const pass = account.viewing.requestViewing(t)
    prompts.answer(account.viewing.useViewing.getState().prompt!, true, false)
    await pass
  }
  try {
    await allow(local)
    expect(markup(host)).toContain('Open channel')
    await allow(target)
    expect(markup(host)).not.toContain('Open channel')
    expect(markup('chat.b.test')).toContain('Open channel')
    account.viewing.leaveChannelVisit(target)
    expect(account.viewing.canView(local)).not.toBeNull()
    expect(markup(host)).toContain('Open channel')
  } finally {
    prompts.release()
  }
})

test('an invite offers the signed-in identity and warns about the operator before joining', () => {
  const account = session()
  const link = parseInviteAt('https://' + host + '/invite/club/', 'https://' + home)!
  const html = render(
    account,
    <>
      <JoinHere invite={link} />
      <JoinForm seed={invite} open={noop} />
    </>
  )
  expect(html).toContain('Join as')
  expect(html).toContain('alice@' + home)
  expect(html).toContain('That instance will see your username')
  expect(html).toContain('Never enter your account password')
  expect(html).toContain('type="password"')
  expect(html).toContain('class="streamer')
})

test('blocked and removed memberships offer leave and dismissal', () => {
  const account = session()
  const markup = (state: string) =>
    render(
      account,
      <Membership
        row={{
          ...place,
          state,
          reason: null,
          joined_at: 1,
          channels: null,
          mentions: null,
          unread: null,
        }}
        open={noop}
        join={noop}
      />
    )
  expect(markup('blocked_here')).toContain('Leave server')
  expect(markup('banned')).toContain('Dismiss')
  expect(markup('refused')).toContain('Try again')
  expect(stateLine({ state: 'future', reason: null })).toContain('unavailable')
})

test('remote messages use the author’s actual instance and the channel enforces read-only mode', () => {
  const account = session()
  const channel = textChannel(1)
  const html = render(
    account,
    <>
      <ServerBody
        place={place}
        detail={serverAnswer('club', {
          channels: [{ ...channel, my_perms: ChannelPermBit.ViewChannels }],
        })}
      />
      <MessageText
        host={host}
        message={msg(4, { author: user('alice'), content: 'Hello from there' })}
      />
    </>
  )
  expect(html).toContain('alice@' + host)
  expect(html).toContain('Hello from there')
  expect(html).toContain('cannot post')
  expect(html).toContain('Members')
  expect(html).not.toContain('>Send<')
})

test('a remote channel only offers recording where sending files is allowed', () => {
  const account = session()
  const s = account.store.getInitialState()
  Object.assign(s, { settings: { ...s.settings, asset_uploads: true } })
  const send = ChannelPermBit.ViewChannels | ChannelPermBit.SendMessages
  const show = (attach: boolean, textOnly = false) =>
    render(
      account,
      <ServerBody
        place={place}
        detail={serverAnswer('club', {
          channels: [
            {
              ...textChannel(1),
              my_perms: attach ? send | ChannelPermBit.AttachFiles : send,
              text_only: textOnly,
            },
          ],
        })}
      />
    )
  expect(show(true)).toContain('aria-label="Record voice message"')
  expect(show(false)).not.toContain('Record voice message')
  expect(show(true, true)).not.toContain('Record voice message')
  Object.assign(s, { settings: { ...s.settings, asset_uploads: false } })
  expect(show(true)).not.toContain('Record voice message')
})

test('server control modes and partner confirmation bind the action, server key and host', () => {
  const account = session()
  const html = render(
    account,
    <>
      <AcceptanceForm
        server="club"
        value={{
          kind: 'home',
          members_in: 'listed',
          remote_cap: null,
          counts: { hosts: 2, remote_members: 8 },
        }}
        saved={noop}
      />
      <PartnerRow row={{ host, state: 'live', last_ok: 120, reason: null }} remove={noop} />
    </>
  )
  expect(html).toContain('Only listed instances')
  expect(html).toContain('8 members from 2 other instances')
  expect(html).toContain('Remove partner')
  expect(html).toContain('Last sync')
  expect(shareContext('Club', { host, action: 'add' })).toBe('["add","club","chat.b.test:8443"]')
  expect(shareContext('Club', { host, action: 'remove' })).toBe(
    '["remove","club","chat.b.test:8443"]'
  )
})
