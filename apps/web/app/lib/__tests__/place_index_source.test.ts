import { expect, test } from 'bun:test'
import type { IndexDoc } from '../palette_index'
import { p2pSourceId } from '../p2p/palette_source'
import { isUnsupported } from '../place/feature'
import { featureOf, HostedAccount, P2pIdentity } from '../place/holder'
import { indexSource } from '../place/index_source'
import type { Channel } from '../types'
import { serverDetail } from './fixtures'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const doc = (over: Partial<IndexDoc>): IndexDoc => ({
  id: 'm5',
  kind: 'message',
  bucket: 'd7',
  source: 'instance',
  server: null,
  channel: null,
  dm: null,
  thread: null,
  msg: 5,
  author: 'bob',
  name: 'bob',
  text: 'hello',
  at: 1,
  ...over,
})

const sides = () => {
  const account = testAccount('ann')
  const app = createPeerFixture(account, 'ann')
  const mine = featureOf(indexSource, HostedAccount.of(account))
  const theirs = featureOf(indexSource, P2pIdentity.of(app))
  if (isUnsupported(mine) || isUnsupported(theirs)) throw new Error('no index source')
  return { account, app, mine, theirs }
}

test('an account and an identity each have the source of their own documents', () => {
  const { account, app, mine, theirs } = sides()
  expect([mine.id, theirs.id]).toEqual(['instance', p2pSourceId(app)])
  expect(account.indexer.indexSource('instance')).toBe(mine)
  expect(featureOf(indexSource, HostedAccount.of(testAccount('bob')))).not.toBe(mine)
})

test('the instance says where its documents are and opens their messages', () => {
  const { account, mine } = sides()
  const opened: number[] = []
  account.store.setState({
    servers: {
      harbor: serverDetail('harbor', {
        channels: [{ id: 1, name: 'general', kind: 'text' } as Channel],
      }),
    },
    openMessage: async (id: number) => void opened.push(id),
  } as never)
  const s = account.store.getState()
  expect(mine.place(doc({ dm: 7 }), s)).toBe('Direct message')
  expect(mine.place(doc({ server: 'harbor', channel: 1 }), s)).toBe('#general')
  expect(mine.place(doc({ server: 'harbor', channel: 1, thread: 3 }), s)).toBe('#general thread')
  expect(mine.place(doc({ server: 'harbor', channel: 9 }), s)).toBe('#channel')
  mine.open(doc({ dm: 7 }))
  mine.open(doc({ kind: 'member', msg: null }))
  expect(opened).toEqual([5])
  expect(account.indexer.docVisible(s, doc({ source: 'nowhere' }))).toBe(false)
})

test('the index follows attached identities, including a replacement in the same slot', () => {
  const { account, theirs } = sides()
  const { indexer, identities } = account
  const first = identities.add('work')
  const source = indexer.indexSource(p2pSourceId(first))
  expect(featureOf(indexSource, P2pIdentity.of(first))).toBe(source!)
  identities.show(first)
  expect(indexer.indexSource(theirs.id)).toBe(theirs)
  identities.unregister('work')
  expect(indexer.indexSource(p2pSourceId(first))).toBeUndefined()
  const next = identities.add('work')
  expect(featureOf(indexSource, P2pIdentity.of(next))).toBe(indexer.indexSource(p2pSourceId(next))!)
  expect(indexer.indexSource(p2pSourceId(next))).not.toBe(source)
  identities.unregister('work')
  expect(indexer.indexSource('instance')).toBe(indexer.instanceSource)
})
