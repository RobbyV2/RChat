import { expect, test } from 'bun:test'
import { channelAccess, channelChange, prepareSources } from '../channel_feed/updates'
import { Secret } from '../secret'
import { ChannelPermBit } from '../types'
import { me, msg, serverAnswer, summary, textChannel } from './fixtures'
import { testAccount } from './test_account'

const channel = { server: 'valley', channel: 17 }
function login() {
  const account = testAccount('river', 'https://garden.test')
  const token = Secret.of('token')
  account.api.setToken(token)
  account.store.setState({
    token,
    me: me('river', { servers: [summary('valley')] }),
    servers: {
      valley: serverAnswer('valley', {
        channels: [
          {
            ...textChannel(17),
            my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
          },
        ],
      }),
    },
  })
  return account
}

test('saved sources resolve each joined server once and never request a list for a guest', async () => {
  const account = login()
  const discovered: string[] = []
  const memberships: string[][] = []
  account.store.setState({
    discoverChannels: async name => {
      discovered.push(name)
    },
    ensureServers: async names => {
      memberships.push(names)
    },
    serversMore: true,
  })
  const choices = [channel, { server: 'valley', channel: 18 }, { server: 'elsewhere', channel: 19 }]
  const signal = new AbortController().signal
  await prepareSources(account, choices, signal)
  expect(discovered).toEqual(['valley'])
  expect(memberships).toEqual([['elsewhere']])
  await prepareSources(account, choices, AbortSignal.abort())
  account.store.setState({ guest: true })
  await prepareSources(account, choices, signal)
  expect(memberships).toHaveLength(1)
  expect(discovered).toHaveLength(1)
})

test('stored channel access changes on moderation or withdrawal but not unrelated updates', () => {
  const account = login()
  const access = channelAccess(account, [channel])
  const first = access.get()
  expect(first[0].channel?.id).toBe(17)
  const changes = new Set([first])
  const stop = access.subscribe(() => changes.add(access.get()))
  account.store.setState({ home: true })
  expect(access.get()).toBe(first)
  account.store.setState({ blocked: { someone: true } })
  expect(access.get()).not.toBe(first)
  account.store.setState({ me: me('river', { servers: [] }) })
  expect(access.get()[0].channel).toBeNull()
  expect(changes.size).toBe(3)
  stop()
  account.store.setState({ signedOut: true })
  expect(changes.size).toBe(3)
})

test('only selected-channel activity advertises new messages and invalidates stale content', () => {
  const ids = new Set([17])
  const at = { channel_id: 17, server: 'valley', dm_id: null, dm_users: null }
  const message = msg(20, { channel_id: 17 })
  expect(channelChange({ ...at, type: 'message', message }, ids)).toBe('new')
  expect(
    channelChange({ ...at, type: 'message', message: { ...message, thread_root_id: 3 } }, ids)
  ).toBeNull()
  expect(
    channelChange({ ...at, type: 'message', channel_id: null, dm_id: 1, message }, ids)
  ).toBeNull()
  expect(channelChange({ ...at, type: 'message', channel_id: 22, message }, ids)).toBeNull()
  expect(channelChange({ ...at, type: 'message_updated', message }, ids)).toBe('invalidate')
  expect(channelChange({ ...at, type: 'message_deleted', id: 20, thread_root_id: null }, ids)).toBe(
    'invalidate'
  )
  expect(channelChange({ ...at, type: 'message_published', id: 20, published_at: 5 }, ids)).toBe(
    'invalidate'
  )
  expect(channelChange({ ...at, type: 'message_unpublished', id: 20 }, ids)).toBe('invalidate')
  expect(
    channelChange({ type: 'channels_perms_changed', server: 'valley', channel_ids: [23, 17] }, ids)
  ).toBe('invalidate')
})
