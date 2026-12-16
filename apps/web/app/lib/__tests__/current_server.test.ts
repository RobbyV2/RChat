import { expect, test } from 'bun:test'
import { currentServer } from '../current_server'
import type { ServerDetail } from '../types'

test('server channel labels expire together when the connection advances', () => {
  const detail = { name: 'home', channels: [] } as unknown as ServerDetail
  const servers = { home: detail }
  expect(currentServer({ servers }, 'home')).toBe(detail)
  expect(currentServer({ servers }, 'constructor')).toBeUndefined()
  const moved = { servers, channelLabelEpoch: 2, channelLabelEpochs: { home: 1 } }
  expect(currentServer(moved, 'home')).toBeUndefined()
  expect(currentServer({ servers, channelLabelEpoch: 2 }, 'home')).toBeUndefined()
  expect(currentServer({ ...moved, channelLabelEpochs: { home: 2 } }, 'home')).toBe(detail)
})
