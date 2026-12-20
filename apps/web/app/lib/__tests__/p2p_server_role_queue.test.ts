import { expect, test } from 'bun:test'
import { Hub, ManualClock, makeMember } from './p2p_server_net'

test('simultaneous role creation uses three distinct positions under the same lock', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('House')
  const ids = await Promise.all(
    ['Red', 'Blue', 'Gold'].map(name =>
      servers.roles.createRole(room, { name, bits: 0, color: null })
    )
  )
  const positions = ids.map(id => servers.sumOf(room).roles[id].pos)
  expect(positions[0]).toBeGreaterThan(positions[1])
  expect(positions[1]).toBeGreaterThan(positions[2])
  expect(new Set(positions).size).toBe(3)
})
