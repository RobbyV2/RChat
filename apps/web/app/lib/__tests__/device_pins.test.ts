import { expect, test } from 'bun:test'
import { ManualTime, flush } from '../clock'
import { pinActions, pinFile, type PinFile } from '../device_pins'
import { pinSpace } from '../offline/owner'
import type { BlobStore } from '../platform/blobs'
import type { Message } from '../types'

const media: PinFile = {
  id: 'ab'.repeat(16),
  message: 19,
  size: 4,
  expires: null,
}
const binary = 'application/octet-stream'
const file = () => new Response('test', { headers: { 'content-type': binary } })

function fixture() {
  const clock = new ManualTime()
  const blocks = new Map<string, Blob>()
  const calls: string[] = []
  const wire = new Uint8Array(102 + 67584)
  wire.fill(42)
  wire.set([0x52, 1], 16)
  wire[102] = 2
  const store: BlobStore = {
    room: async () => null,
    get: async key => blocks.get(key) ?? null,
    put: async (key, blob, live) => {
      if (!live || live()) blocks.set(key, blob)
    },
    remove: async key => {
      blocks.delete(key)
    },
    create: async () => {
      throw new Error('unexpected writer')
    },
    clear: async () => {
      blocks.clear()
    },
  }
  const owner = {
    origin: 'https://chat.example',
    username: 'alice',
    instance: 'site',
    device: 'one',
    signal: new AbortController().signal,
    shared: false as const,
  }
  const session = { active: true }
  const requests = {
    create: async () => {
      calls.push('create')
      return new Response(wire, {
        headers: {
          'content-type': binary,
          expires: new Date(clock.now() + 60000).toUTCString(),
        },
      })
    },
    open: async (id: string, blob: Blob) => {
      calls.push('open')
      expect(id).toBe('2a'.repeat(16))
      expect(new Uint8Array(await blob.arrayBuffer())).toEqual(wire)
      return file()
    },
    remove: async (id: string) => {
      calls.push('remove')
      expect(id).toBe('2a'.repeat(16))
      return new Response(null)
    },
  }
  const pins = (username: string) =>
    pinActions(
      store,
      clock,
      pinSpace({ ...owner, username }),
      media,
      () => session.active,
      requests
    )
  return { copy: pins('alice'), other: pins('bob'), blocks, requests, calls, session, clock, store }
}

test('personal copies require consent and never persist the clear download', async () => {
  const { copy, other, calls, blocks } = fixture()
  expect(await copy.deadline()).toBeNull()
  await expect(copy.save(false)).rejects.toThrow()
  expect(calls).toEqual([])
  await copy.save(true)
  expect(await other.deadline()).toBeNull()
  expect(calls).toEqual(['create'])
  expect(await (await copy.open()).text()).toBe('test')
  expect(blocks.size).toBe(1)
  for (const [slot, block] of blocks) {
    for (const name of ['alice', media.id, 'chat.example']) expect(slot).not.toContain(name)
    expect(await block.text()).not.toContain('test')
  }
  await copy.remove()
  expect(calls).toEqual(['create', 'open', 'remove'])
  expect(blocks.size).toBe(0)
})

test('expiry drops local bytes without contacting the site', async () => {
  const { copy, calls, blocks, clock } = fixture()
  await copy.save(true)
  clock.advance(60001)
  await flush()
  expect(blocks.size).toBe(0)
  await expect(copy.open()).rejects.toThrow()
  expect(calls).toEqual(['create'])
})

test('a denied read drops the copy, and ending a session discards late bytes', async () => {
  const { copy, blocks, requests, session } = fixture()
  await copy.save(true)
  requests.open = async () => new Response(null, { status: 404 })
  await expect(copy.open()).rejects.toThrow()
  expect(blocks.size).toBe(0)
  await copy.save(true)
  requests.open = async () => {
    session.active = false
    return file()
  }
  await expect(copy.open()).rejects.toThrow()
})

test('a failed local write revokes the just-issued grant', async () => {
  const { copy, blocks, requests, calls, store } = fixture()
  store.put = async () => {
    throw new Error('quota')
  }
  await expect(copy.save(true)).rejects.toThrow('quota')
  expect(calls).toEqual(['create', 'remove'])
  expect(blocks.size).toBe(0)
  requests.create = async () => file()
  await expect(copy.save(true)).rejects.toThrow()
  expect(blocks.size).toBe(0)
})

test('the device action excludes temporary, forwarded and encrypted messages', () => {
  const msg = {
    id: media.message,
    kind: 'user',
    author: { username: 'alice' },
    media: { id: media.id, size: 4, kind: 'server', expires_at: null },
  } as Message
  expect(pinFile(msg, 'alice', 0)).toEqual(media)
  expect(pinFile(msg, 'bob', 0)).toBeNull()
  for (const extra of [{ expires_at: 1000 }, { forward: {} }, { e2ee: {} }])
    expect(pinFile({ ...msg, ...extra } as Message, 'alice', 0)).toBeNull()
})
