import { expect, test } from 'bun:test'
import { P } from '../p2p/state'
import { Hub, ManualClock, makeMember } from './p2p_server_net'

test('a direct channel rule queued after a category change wins and stops future copies', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('House')
  const category = await servers.categories.createCategory(room, 'Home')
  const channel = await servers.addChannelIn(room, 'Plans', category)
  const subject = 'r:everyone'
  await Promise.all([
    servers.setCategoryOverwrite(room, category, subject, P.SendMessages, 0),
    servers.setOverwrite(room, channel, subject, 0, P.SendMessages),
  ])
  const { overwrites, chcats } = servers.sumOf(room)
  expect(chcats[channel].sync).toBe(false)
  expect(overwrites[category][subject]).toEqual({ allow: P.SendMessages, deny: 0 })
  expect(overwrites[channel][subject]).toEqual({ allow: 0, deny: P.SendMessages })
})

test('a category deleted ahead of channel creation leaves no newly created channel', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('House')
  const category = await servers.categories.createCategory(room, 'Home')
  const before = Object.keys(servers.sumOf(room).channels)
  const deleting = servers.categories.deleteCategory(room, category)
  const adding = servers.addChannelIn(room, 'Plans', category)
  await deleting
  await expect(adding).rejects.toThrow('Unknown category')
  expect(Object.keys(servers.sumOf(room).channels)).toEqual(before)
})
