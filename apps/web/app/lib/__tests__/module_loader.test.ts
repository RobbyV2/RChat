import { expect, test } from 'bun:test'
import { moduleLoader } from '../module_loader'

test('an unloaded module cannot publish a late result or clear the next load', async () => {
  const seen: number[] = []
  const slot = moduleLoader<{ id: number }>('unavailable', () => seen.push(slot.get().id))
  const late = slot.ready(async () => ({ id: 1 }))
  slot.unload()
  const failed = slot.ready(async () => {
    throw new Error('offline')
  })
  slot.unload()
  const current = slot.ready(async () => ({ id: 3 }))
  await late
  await expect(failed).rejects.toThrow('offline')
  expect(slot.ready(async () => ({ id: 4 }))).toBe(current)
  await current
  expect(slot.get().id).toBe(3)
  expect(seen).toEqual([3])
})
