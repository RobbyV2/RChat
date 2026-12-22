import { expect, test } from 'bun:test'
import { downloadP2pHistory, P2P_BULK_CAPABILITY, type P2pHistoryEvent } from '../offline/p2p'

const event = (
  id: string,
  prev: string[] = [],
  sender = 'alice',
  createdAt = 1
): P2pHistoryEvent => ({
  id,
  prev,
  sender,
  createdAt,
})

test('walks history with bulk-capable and legacy peers without duplicate events', async () => {
  const calls: boolean[] = []
  const peer = {
    id: 'peer',
    capabilities: [P2P_BULK_CAPABILITY],
    async pull(request: { bulk: boolean }) {
      calls.push(request.bulk)
      return calls.length === 1
        ? { events: [event('older', ['root'])], more: false }
        : { events: [], more: false }
    },
  }
  const result = await downloadP2pHistory({ room: 'r', peers: [peer], heads: ['head'] })
  expect(calls).toEqual([true, true])
  expect(result.events.map(x => x.id)).toEqual(['older'])
  expect(result.partial).toBe(false)
})

test('does not leave a channel walk attached to unrelated room history', async () => {
  const peer = {
    id: 'peer',
    async pull() {
      return { events: [event('other', [], 'alice', 0)], more: true }
    },
  }
  const result = await downloadP2pHistory({
    room: 'r',
    channel: { id: 'channel', createdAt: 10 },
    peers: [peer],
    heads: ['head'],
  })
  expect(result.events).toEqual([])
})
