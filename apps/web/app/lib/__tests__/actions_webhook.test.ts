import { afterEach, beforeAll, expect, test } from 'bun:test'
import { ctxFor } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { menuItems } from '../actions/menu'
import type { Target } from '../actions/types'
import { getHomeSession } from '../client/client'
import { HostedServer } from '../place/place'
import type { OutRow } from '../place/outgoing_webhooks'
import type { HookRow } from '../place/webhooks'
import { Secret } from '../secret'
import { useStore } from '../store'
import { Perm } from '../types'
import { me, member, paged, role, serverDetail } from './fixtures'

const initial = useStore.getState()
beforeAll(registerAppActions)
afterEach(() => useStore.setState(initial, true))

const hook: HookRow = {
  key: '7',
  name: 'Deploys',
  owner: null,
  channel: '1',
  avatar: { kind: 'identicon', color: null },
  seed: '@webhook:7',
  lastUsed: undefined,
  by: null,
  follow: null,
  mine: true,
  pending: 0,
}
const out: OutRow = {
  key: '9',
  name: 'Mirror',
  url: 'https://example.test/hook',
  urlHidden: false,
  events: [],
  creator: null,
  by: null,
  enabled: true,
  disabledAt: null,
  disabledReason: null,
  mine: true,
  takesOver: false,
}

const state = (perms: bigint) =>
  useStore.setState({
    token: Secret.of('tok'),
    me: me('alice', { servers: [{ name: 's' } as never] }),
    servers: { s: serverDetail('s', { roles: [role(1, '#f00', perms)] }) },
    members: { s: paged([member('alice', { role_ids: [1] })]) },
  })

const labels = (t: Target) =>
  menuItems(ctxFor(useStore.getState(), t, 'menu')).map(i => i.label)

test("a hosted server's webhook rows have the menu a P2P server's rows have", () => {
  const place = HostedServer.open(getHomeSession(), 's')
  state(Perm.ManageWebhooks)
  expect(labels({ kind: 'webhook', place, row: hook })).toEqual(['New URL', 'Delete Webhook'])
  expect(labels({ kind: 'out_webhook', place, row: out })).toEqual([
    'Send Test Event',
    'New Secret',
    'Delete Outgoing Webhook',
  ])
  state(0n)
  expect(labels({ kind: 'webhook', place, row: hook })).toEqual([])
  expect(labels({ kind: 'out_webhook', place, row: out })).toEqual([])
})
