import { expect, test } from 'bun:test'
import { previewConfigFile } from '../platform/desktop_files'
import type { Invoke } from '../platform/desktop'

const incoming = (size: number | null, chunks: ArrayBuffer[], moved?: () => void) => {
  const calls: unknown[] = []
  const call: Invoke = async <T>(command: string, args?: unknown) => {
    calls.push([command, args])
    if (command === 'config_preview') return size as T
    if (command === 'config_chunk') {
      moved?.()
      return chunks.shift() as T
    }
    return undefined as T
  }
  return { call, calls }
}

test('a system export arrives whole and the IPC arguments never contain a path', async () => {
  const first = new ArrayBuffer(1024 * 1024)
  const { call, calls } = incoming(first.byteLength + 7, [first, new ArrayBuffer(7)])
  expect((await previewConfigFile(12, () => true, call))?.size).toBe(first.byteLength + 7)
  expect(calls).toEqual([
    ['config_preview', { id: 12 }],
    ['config_chunk', { id: 12 }],
    ['config_chunk', { id: 12 }],
    ['config_dismiss', { id: 12 }],
  ])
})

test('native refusal and an account switch stop a read and release the file', async () => {
  const denied = incoming(null, [])
  expect(await previewConfigFile(1, () => true, denied.call)).toBeNull()
  expect(denied.calls).toHaveLength(2)
  let live = true
  const moving = incoming(2 * 1024 * 1024, [new ArrayBuffer(1024 * 1024)], () => {
    live = false
  })
  expect(await previewConfigFile(2, () => live, moving.call)).toBeNull()
  expect(moving.calls).toHaveLength(3)
  expect(moving.calls.at(-1)).toEqual(['config_dismiss', { id: 2 }])
})

test('oversized announcements and truncated chunks are never decoded', async () => {
  for (const size of [257 * 1024 * 1024, 0, 12]) {
    const { call, calls } = incoming(size, [new ArrayBuffer(11)])
    await expect(previewConfigFile(1, () => true, call)).rejects.toThrow('settings file')
    expect(calls.at(-1)).toEqual(['config_dismiss', { id: 1 }])
  }
})

test('leaving the visible settings section revokes only its own open export', async () => {
  const requested: unknown[] = []
  const answer = Promise.withResolvers<number>()
  let visible = true
  const call: Invoke = async <T>(command: string, args?: unknown) => {
    requested.push([command, args])
    if (command === 'config_preview') return (await answer.promise) as T
    return undefined as T
  }
  const opening = previewConfigFile(7, () => visible, call)
  visible = false
  answer.resolve(1024)
  expect(await opening).toBeNull()
  expect(requested).toEqual([
    ['config_preview', { id: 7 }],
    ['config_dismiss', { id: 7 }],
  ])
})
