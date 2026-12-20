import { expect, test } from 'bun:test'
import { CANT_TEXT } from '../p2p/flows'
import { Hub, ManualClock, makeMember } from './p2p_server_net'

test('queued server commands read the last committed register and channel order', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('Home')
  const [one, two] = await Promise.all([
    servers.addChannel(room, 'First'),
    servers.addChannel(room, 'Second'),
  ])
  const first = servers.sumOf(room).channels[one]
  const second = servers.sumOf(room).channels[two]
  expect(second.pos).toBe(first.pos + 1)
  await Promise.all([
    servers.emitter.setName(room, 'Garden'),
    servers.emitter.setHistory(room, 'joined'),
    servers.emitter.setSystem(room, { ch: one, join: true, leave: false }),
    servers.emitter.setFeatures(room, { typing: false }),
    servers.emitter.setFeatures(room, { reactions: false }),
    servers.emitter.editChannel(room, one, { name: 'New', topic: 'Combined' }),
    servers.emitter.editChannel(room, one, { disappear_seconds: 300 }),
  ])
  const s = servers.sumOf(room)
  expect(s.settings).toMatchObject({
    name: 'Garden',
    history: 'joined',
    system: { ch: one, join: true, leave: false },
  })
  expect(s.features?.sw).toEqual({ typing: false, reactions: false })
  expect(s.channels[one]).toMatchObject({ name: 'New', topic: 'Combined', disappear_seconds: 300 })
  expect(first.name).toBe('First')
})

test('removing a channel before a queued settings command prevents a stale write', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('Home')
  const ch = await servers.addChannel(room, 'Temporary')
  const removing = servers.emitter.editChannel(room, ch, { gone: true })
  const next = servers.emitter.setChannelFeatures(room, ch, { typing: false })
  await removing
  await expect(next).rejects.toThrow(CANT_TEXT)
  expect(servers.sumOf(room).channelFeatures[ch]).toBeUndefined()
})
