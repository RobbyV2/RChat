import { expect, test } from 'bun:test'
import { Hub, ManualClock, makeMember } from './p2p_server_net'

test('parallel category and separator edits keep independent values and distinct positions', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('House')
  const c = servers.categories
  const [one, two] = await Promise.all([
    c.createCategory(room, 'First'),
    c.createCategory(room, 'Second'),
  ])
  const [line, dots] = await Promise.all([
    c.createSeparator(room, 'Line', 'line', one),
    c.createSeparator(room, 'Dots', 'dots', one),
  ])
  await Promise.all([
    c.editCategory(room, one, { name: 'Green' }),
    c.editCategory(room, one, { style: 'line' }),
    c.editSeparator(room, line, { label: 'New' }),
    c.editSeparator(room, line, { style: 'plain' }),
  ])
  const { categories, separators } = servers.sumOf(room)
  expect(categories[one].pos).toBeLessThan(categories[two].pos)
  expect(separators[line].pos).toBeLessThan(separators[dots].pos)
  expect(categories[one]).toMatchObject({ name: 'Green', style: 'line' })
  expect(separators[line]).toMatchObject({ label: 'New', style: 'plain' })
})

test('a category deletion queued before a new channel placement rejects the placement', async () => {
  const { servers } = await makeMember(new Hub(), 'Alice', new ManualClock())
  const room = await servers.create('House')
  const c = servers.categories
  const category = await c.createCategory(room, 'Tidy')
  const channel = await servers.addChannel(room, 'Notes')
  const drop = c.deleteCategory(room, category)
  const place = c.placeChannel(room, channel, category)
  await drop
  await expect(place).rejects.toThrow('Unknown category')
  expect(servers.sumOf(room).chcats[channel]).toBeUndefined()
})
