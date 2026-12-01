import { expect, test } from 'bun:test'
import type { ChannelView } from '../p2p/server/types'
import { hostedChannelLinks, peerChannelLinks } from '../place/channel_links'
import { createPeerFixture, peerServerView } from './peer_fixture'
import { testAccount } from './test_account'

test('hosted links use the account address and carry visited servers only for guests', async () => {
  const account = testAccount('ann')
  const requests: unknown[] = []
  Object.assign(account.api, {
    call: async (_op: unknown, args: unknown) => {
      requests.push(args)
      return [
        {
          server: 'pond',
          server_name: 'The Pond',
          channel_id: 8,
          name: 'radio',
          kind: 'voice',
          sensitive: true,
          own: false,
        },
      ]
    },
  })
  const signal = new AbortController().signal
  const links = hostedChannelLinks(account, 'pond')
  const member = links.get()
  const found = await member('rad', signal)
  expect(found).toEqual([
    {
      name: 'radio',
      server: null,
      href: account.shareOrigin + '/s/pond/8/',
      voice: true,
      sensitive: true,
      own: false,
    },
  ])
  expect(links.get()).toBe(member)
  account.store.setState({ me: null, guest: true, guestServers: ['pond'] })
  await links.get()('rad', signal)
  expect(requests).toEqual([
    { body: { query: 'rad', current: 'pond', servers: [] }, signal },
    { body: { query: 'rad', current: 'pond', servers: ['pond'] }, signal },
  ])
  expect(links.get()).not.toBe(member)
})

test('a peer lists visible channels of joined rooms and drops a room while its access is being resolved', async () => {
  const account = testAccount('ann')
  const app = createPeerFixture(account, 'ann')
  const channel = (id: string, pos: number): ChannelView => ({
    id,
    name: 'Radio ' + id,
    kind: 'voice',
    pos,
    send: true,
    exempt: false,
    perms: 0n,
    over: {},
    everyoneSees: true,
    cat: null,
    sync: false,
  })
  const near = peerServerView('near', 'A', {
    name: 'Zebra',
    channels: [
      { ...channel('old', 0), gone: true },
      { ...channel('fm', 1), sensitive: true },
    ],
  })
  const far = peerServerView('far', 'B', {
    name: 'Alpine',
    channels: Array.from({ length: 12 }, (_, n) => channel(String(n), n)),
  })
  const servers = { near, far, left: { ...near, id: 'left', me: 'leave' as const } }
  app.useP2p.setState({ me: 'A', enabled: true, servers })
  const links = peerChannelLinks(app, near.id)
  const first = links.get()
  const signal = new AbortController().signal
  const found = await first('RADIO', signal)
  expect(found).toHaveLength(10)
  expect(found[0]).toEqual({
    name: 'Radio fm',
    server: null,
    href: account.shareOrigin + '/p/#/near/fm/',
    voice: true,
    sensitive: true,
    own: true,
  })
  expect(found.slice(1).every(row => row.server === 'Alpine')).toBe(true)
  expect((await first('alpine', signal))[0].name).toBe('Radio 0')
  app.useP2p.setState({ servers: { ...servers, near: { ...near, awaitingAcl: true } } })
  expect(links.get()).not.toBe(first)
  expect(await links.get()('Zebra', signal)).toEqual([])
  app.useP2p.setState({ enabled: false })
  expect(await links.get()('radio', signal)).toEqual([])
})
