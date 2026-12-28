import { expect, test } from 'bun:test'
import { ops } from '../api/gen'
import { eligibleChannel, loadChannels } from '../channel_feed/sources'
import { Secret } from '../secret'
import type { RChatState } from '../store_types'
import { ChannelPermBit, type Channel, type ServerDetail } from '../types'
import { drain, me, serverAnswer, summary, textChannel } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const source = { server: 'garden', channel: 3 }
const signal = new AbortController().signal
const { ViewChannels, ReadHistory } = ChannelPermBit
const room = (id: number, changes: Partial<Channel> = {}): Channel => ({
  ...textChannel(id),
  my_perms: ViewChannels | ReadHistory,
  ...changes,
})
const garden = (changes: Partial<ServerDetail> = {}) =>
  serverAnswer('garden', { channels: [room(3)], ...changes })

function reader() {
  const account = testAccount('reader', 'https://feed.test')
  const token = Secret.of('feed-fixture')
  account.api.setToken(token)
  account.store.setState({ token, me: me('reader', { servers: [summary('garden')] }) })
  return account
}

test('channel discovery hydrates only a chosen joined server without visiting or marking it read', async () => {
  const account = reader()
  const { store } = account
  const before = store.getState()
  const asked: string[] = []
  answerOp(account.api, ops.get_server, ({ path }) => {
    asked.push(path.name)
    return garden({
      channels: [
        room(3, { announcement: true, restrict_send: true }),
        room(4, { sensitive: true }),
        room(5, { kind: 'forum' }),
        room(6, { kind: 'voice' }),
        room(7, { my_perms: ViewChannels }),
        room(8, { my_perms: ReadHistory }),
        room(9, { my_perms: 0n }),
        room(10),
      ],
      read_only: [3],
      seal: { on: true, forced: true },
    })
  })
  expect(eligibleChannel(account, source)).toBeNull()
  expect(await loadChannels(account, 'elsewhere', signal)).toEqual([])
  expect(asked).toEqual([])
  const channels = await loadChannels(account, 'garden', signal)
  expect(channels.map(c => c.id)).toEqual([3, 10])
  expect(eligibleChannel(account, source)).toBe(channels[0])
  expect(await loadChannels(account, 'garden', signal)).toEqual(channels)
  expect(asked).toEqual(['garden'])
  const now = store.getState()
  expect(now.servers.garden.channels).toHaveLength(8)
  expect(now.view).toBe(before.view)
  expect(now.reads).toBe(before.reads)
  expect(now.pings).toBe(before.pings)
  expect(now.messages).toBe(before.messages)
})

test('eligibility rechecks the active account, membership, labels, access and channel identity', () => {
  const account = reader()
  const { store } = account
  const details = garden()
  store.setState({ servers: { garden: details } })
  const initial = store.getState()
  const viewer = initial.me!
  const patches: Partial<RChatState>[] = [
    { guest: true },
    { signedOut: true },
    { authExpired: true },
    { streamer: true },
    { policyPending: true },
    { token: null },
    { me: null },
    { me: { ...viewer, protections: { restricted: true, unmet: [] } } },
    { me: { ...viewer, password_temporary: { change: 'required', expires_at: null } } },
    { me: { ...viewer, servers: [] }, view: { kind: 'channel', server: 'garden', channelId: 3 } },
    { servers: { garden: garden({ name: 'elsewhere' }) } },
    { servers: { garden: garden({ channels: [] }) } },
    { servers: { garden: garden({ channels: [textChannel(3)] }) } },
    { channelLabelEpoch: 1 },
    { staffAsk: 3 },
    { staffOpen: [3] },
    { staffShut: { kind: 'channel', server: 'garden', channelId: 3 } },
  ]
  for (const state of ['pending', 'held', 'rules'] as const)
    patches.push({ servers: { garden: garden({ gate: { state, missing: [] } }) } })
  expect(eligibleChannel(account, source)?.id).toBe(3)
  for (const patch of patches) {
    store.setState({ ...initial, ...patch })
    expect(eligibleChannel(account, source)).toBeNull()
  }
  store.setState(initial)
  expect(eligibleChannel(account, { ...source, server: 'elsewhere' })).toBeNull()
  expect(eligibleChannel(account, { ...source, channel: -1 })).toBeNull()
  for (const mode of ['live', 'lite', 'parked'] as const) {
    account.mode = mode
    expect(eligibleChannel(account, source)).toBeNull()
  }
  account.mode = 'shown'
  account.socketAllowed = false
  expect(eligibleChannel(account, source)).toBeNull()
  account.socketAllowed = true
  account.api.setToken(Secret.of('different-session'))
  expect(eligibleChannel(account, source)).toBeNull()
  account.api.setToken(null)
  expect(eligibleChannel(account, source)).toBeNull()
})

test('discovery never sends a mismatched credential or hands a result to a replacement session', async () => {
  const account = reader()
  const held = Promise.withResolvers<ServerDetail>()
  let requests = 0
  answerOp(account.api, ops.get_server, () => {
    requests++
    return held.promise
  })
  account.api.setToken(Secret.of('other-session'))
  expect(await loadChannels(account, 'garden', signal)).toEqual([])
  expect(requests).toBe(0)
  account.api.setToken(account.store.getState().token)
  const result = loadChannels(account, 'garden', signal)
  const replacement = Secret.of('replacement-session')
  account.store.setState({ token: replacement })
  account.api.setToken(replacement)
  held.resolve(garden())
  expect(await result).toEqual([])
  expect(requests).toBe(1)
})

test('a viewing pass for a personally marked channel cannot surface it in Feed', async () => {
  const account = reader()
  account.store.setState({ servers: { garden: garden() } })
  const target = account.viewing.instanceTarget(account.store.getState(), 'garden', 3)!
  const host = account.viewing.registerPromptHost()!
  try {
    account.viewing.markPersonally(target, true)
    expect(eligibleChannel(account, source)).toBeNull()
    const approval = account.viewing.requestViewing(target)
    host.answer(account.viewing.useViewing.getState().prompt!, true, true)
    expect(await approval).not.toBeNull()
    expect(eligibleChannel(account, source)).toBeNull()
    expect(await loadChannels(account, 'garden', signal)).toEqual([])
  } finally {
    account.viewing.markPersonally(target, false)
    host.release()
  }
  expect(eligibleChannel(account, source)?.id).toBe(3)
})

test('membership as a site admin does not opt in to staff-only views', async () => {
  const account = reader()
  account.store.setState({
    me: me('reader', { is_site_admin: true, servers: [summary('garden')] }),
    servers: { garden: garden({ channels: [room(3), room(4, { restrict_view: true }), room(5)] }) },
    staffOpen: [5],
  })
  const channels = await loadChannels(account, 'garden', signal)
  expect(channels.map(c => c.id)).toEqual([3])
  expect(account.store.getState().staffAsk).toBeNull()
})

test('one picker can stop waiting without cancelling another consumer of server discovery', async () => {
  const account = reader()
  const held = Promise.withResolvers<ServerDetail>()
  let requests = 0
  answerOp(account.api, ops.get_server, () => {
    requests++
    return held.promise
  })
  const controller = new AbortController()
  const closed = loadChannels(account, 'garden', controller.signal)
  const visible = loadChannels(account, 'garden', signal)
  controller.abort()
  expect(await closed).toEqual([])
  expect(await loadChannels(account, 'garden', controller.signal)).toEqual([])
  account.store.getState().applyWsEvent({
    type: 'channel_updated',
    server: 'garden',
    channel: room(3, { sensitive: true }),
  })
  held.resolve(garden({ channels: [room(3), room(4)] }))
  expect((await visible).map(c => c.id)).toEqual([4])
  expect(requests).toBe(1)
  expect(eligibleChannel(account, source)).toBeNull()
})

test('session end discards a late server response before it can populate the store', async () => {
  const account = reader()
  const held = Promise.withResolvers<ServerDetail>()
  answerOp(account.api, ops.get_server, () => held.promise)
  const result = loadChannels(account, 'garden', signal)
  account.lifetime.endSession()
  expect(await result).toEqual([])
  held.resolve(garden())
  await drain()
  expect(account.store.getState().servers.garden).toBeUndefined()
})

test('unreported permissions need discovery and a changed label epoch discards its old response', async () => {
  const account = reader()
  const { store } = account
  store.setState({ servers: { garden: garden({ channels: [textChannel(3)] }) } })
  const held = Promise.withResolvers<ServerDetail>()
  let calls = 0
  answerOp(account.api, ops.get_server, () => (++calls === 1 ? held.promise : garden()))
  expect(eligibleChannel(account, source)).toBeNull()
  const first = loadChannels(account, 'garden', signal)
  expect(calls).toBe(1)
  store.setState({ channelLabelEpoch: 1 })
  held.resolve(garden())
  expect(await first).toEqual([])
  expect(eligibleChannel(account, source)).toBeNull()
  expect(await loadChannels(account, 'garden', signal)).toEqual([room(3)])
  expect(calls).toBe(2)
  expect(store.getState().channelLabelEpochs.garden).toBe(1)
  expect(eligibleChannel(account, source)?.id).toBe(3)
})

test('a membership change during channel discovery prevents a late result from appearing', async () => {
  const account = reader()
  const held = Promise.withResolvers<ServerDetail>()
  answerOp(account.api, ops.get_server, () => held.promise)
  const result = loadChannels(account, 'garden', signal)
  account.store.setState({ me: me('reader') })
  held.resolve(garden())
  expect(await result).toEqual([])
  expect(eligibleChannel(account, source)).toBeNull()
})
