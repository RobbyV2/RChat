import { expect, test } from 'bun:test'
import { chatScope, threadScope, type P2pChat } from '../p2p/app/store'
import { identityScopeKey } from '../p2p/app/host'
import type { P2pMessage } from '../p2p/dm'
import type { PurgeReq } from '../p2p/purge'
import '../place/selection'
import { pickingFor } from '../selection_store'
import { flush, testClock } from './helpers/test_clock'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

function peer(ch?: string) {
  const account = testAccount('ann')
  const app = createPeerFixture(account, 'ann')
  const chat: P2pChat = {
    room: 'room',
    peer: ch ? '' : 'B',
    ch,
    messages: [],
    more: false,
    loading: false,
    readSeq: 0,
    missed: [],
  }
  app.useP2p.setState({
    account: 'ann',
    me: 'A',
    chat,
    home: !ch,
    server: ch ? { room: chat.room, ch } : null,
  })
  const counts: [string, PurgeReq][] = []
  const purges: [string, PurgeReq][] = []
  app.p2pDm.purgeCount = async (key, req) => {
    counts.push([key, req])
    return { held: 2, more: true }
  }
  app.p2pDm.purge = async (key, req) => {
    purges.push([key, req])
    return null
  }
  const state = account.store.getState
  const scope = identityScopeKey(app.localId, chatScope(chat.room, ch))
  state().startSelection(scope)
  return { app, chat, state, counts, purges, scope }
}

test('a peer pick follows its event when an older row takes its display number', () => {
  const { app, chat, state, scope } = peer()
  const said = (id: string) =>
    ({ id, sender: 'A', ts: 1000, body: id, reactions: [], att: [] }) as P2pMessage
  const source = pickingFor(app.owner, scope)
  app.useP2p.setState({ chat: { ...chat, messages: [said('second')] } })
  const [row] = source.rows.get()
  app.useP2p.setState({ chat: { ...chat, messages: [said('first'), said('second')] } })
  expect(source.rows.get()[0].id).toBe(row.id)
  state().toggleSelect(scope, row)
  expect([...(state().selection?.ids ?? [])]).toEqual(['second'])
  app.useP2p.setState({ chat: { ...chat, messages: [said('first')] } })
  expect(source.key(row)).toBeNull()
})

test('a peer delete keeps the cutoff used for the confirmation count', async () => {
  const clock = testClock(1000)
  const { state, counts, purges } = peer()
  state().selectAllMessages()
  clock.advance(100)
  state().askDeleteSelection()
  clock.advance(100)
  await flush()
  expect(state().confirm?.body).toContain('At least 2 messages')
  expect(counts.at(-1)).toEqual(['room', { range: { to: 1100, by: 'A' }, except: [] }])
  clock.advance(100)
  state().confirm?.action('')
  await flush()
  expect(purges).toEqual([counts.at(-1)])
  expect(state().toast?.text).toBe('Deleted at least 2 messages')
})

test('a peer delete cannot move to another channel while counting or confirming', async () => {
  const { app, chat, state, purges } = peer('c1')
  const show = (ch: string) =>
    app.useP2p.setState({ chat: { ...chat, ch }, server: { room: chat.room, ch } })
  state().selectAllMessages()
  state().askDeleteSelection()
  show('c2')
  await flush()
  expect(state().confirm).toBeNull()
  show('c1')
  state().askDeleteSelection()
  await flush()
  expect(state().confirm?.body).toContain('At least 2 messages')
  show('c2')
  state().confirm?.action('')
  await flush()
  expect(purges).toEqual([])
})

test('a peer thread only offers deletion while its panel is open', async () => {
  const { app, chat, state } = peer()
  const thread = { ...chat, ch: null, root: 'first', head: null }
  app.useP2p.setState({ thread, panel: 'thread' })
  state().startSelection(identityScopeKey(app.localId, threadScope(thread)))
  state().selectAuthorMessages('A')
  state().askDeleteSelection()
  app.useP2p.setState({ panel: 'search' })
  await flush()
  expect(state().confirm).toBeNull()
  app.useP2p.setState({ panel: 'thread' })
  state().askDeleteSelection()
  await flush()
  expect(state().confirm?.body).toContain('Delete all your messages in this thread?')
})
