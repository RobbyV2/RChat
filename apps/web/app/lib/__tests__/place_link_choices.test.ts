import { expect, test } from 'bun:test'
import { ops } from '../api/gen'
import { hostedLinkChoices, peerLinkChoices, mayInsertChoice } from '../place/link_choices'
import { createPeerFixture, peerServerView } from './peer_fixture'
import { testAccount } from './test_account'

const signal = new AbortController().signal

test('a partner beyond the loaded DM page is looked up by name, once, and rechecked on insertion', async () => {
  const account = testAccount('ann')
  const calls: string[] = []
  Object.assign(account.api, {
    call: async (op: { path: string }, args: { body: unknown }) => {
      calls.push(op.path)
      if (op === ops.suggest_dm_links) {
        expect(args.body).toEqual({ query: 'Bob' })
        return [{ dm_id: 81, username: 'bob', display_name: 'Bob' }]
      }
      if (op === ops.place_locations) return [null]
      return []
    },
  })
  account.store.setState({ dmsMore: true, dms: [] })
  const choices = await hostedLinkChoices(account)('Bob', signal)
  expect(choices.map(c => c.target)).toEqual([{ kind: 'dm', dmId: 81 }])
  expect(calls.filter(path => path === '/places/dms')).toHaveLength(1)
  expect(await mayInsertChoice(account, null, choices[0], signal)).toBe(false)
  account.store.setState({ dmsMore: false })
  calls.length = 0
  expect(await hostedLinkChoices(account)('Bob', signal)).toEqual([])
  expect(calls).not.toContain('/places/dms')
})

test('peer destination names stay on their identity and a room that was left cannot be inserted', async () => {
  const account = testAccount('ann')
  const app = createPeerFixture(account, 'ann')
  const room = peerServerView('room', 'A', { name: 'Alpine' })
  const calls: unknown[] = []
  Object.assign(account.api, {
    call: (...args: unknown[]) => {
      calls.push(args)
      return []
    },
  })
  app.useP2p.setState({ enabled: true, loading: false, me: 'A', servers: { room } })
  const choices = await peerLinkChoices(app)('Alpine', signal)
  expect(choices.map(c => c.id)).toEqual(['/p/room/'])
  expect(await mayInsertChoice(account, app, choices[0], signal)).toBe(true)
  app.useP2p.setState({ servers: { room: { ...room, me: 'leave' } } })
  expect(await peerLinkChoices(app)('Alpine', signal)).toEqual([])
  expect(await mayInsertChoice(account, app, choices[0], signal)).toBe(false)
  expect(calls).toEqual([])
})
