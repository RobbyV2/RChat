import { expect, test } from 'bun:test'
import { encode, MEDIA_TYPE } from '../api/protobuf'
import { ManualTime, flush } from '../clock'
import type { PinFile } from '../device_pins'
import { ipfsActions } from '../ipfs_pins'
import type { BlobStore } from '../platform/blobs'

const file: PinFile = { id: 'ab'.repeat(16), message: 19, expires: null, size: 4 }
const binary = (text: string) =>
  new Response(text, { headers: { 'content-type': 'application/octet-stream' } })

function fixture() {
  const clock = new ManualTime()
  const stored = new Map<string, Blob>()
  const log: string[] = []
  const gate = { allowed: false, live: true }
  const record = {
    pin: '2a'.repeat(16),
    cid: 'bafkrei' + 'a'.repeat(52),
    receipt: 'r'.repeat(115),
    expires_at: clock.now() / 1000 + 60,
    padded_size: 67584,
  }
  const store: BlobStore = {
    room: async () => null,
    get: async key => stored.get(key) ?? null,
    put: async (key, blob, valid) => {
      if (valid?.()) stored.set(key, blob)
    },
    remove: async key => {
      stored.delete(key)
    },
    clear: async () => {
      stored.clear()
    },
    create: async () => {
      throw new Error('unexpected writer')
    },
  }
  const rpc = {
    allowed: async () => {
      log.push('offer')
      return gate.allowed
    },
    create: async () => {
      log.push('pin')
      return Response.json(record)
    },
    read: async (pin: string, sealed: string) => {
      expect(pin).toBe(record.pin)
      expect(sealed).toBe(record.receipt)
      log.push('read')
      return binary('test')
    },
    remove: async (pin: string) => {
      expect(pin).toBe(record.pin)
      log.push('unpin')
      return new Response(null)
    },
  }
  const pins = (prefix: string) => ipfsActions(store, clock, prefix, file, () => gate.live, rpc)
  return { clock, stored, log, gate, record, store, rpc, copy: pins('one:'), other: pins('two:') }
}

test('IPFS publication requires both choices and a fresh allow decision for this file', async () => {
  const { copy, gate, log, stored } = fixture()
  await expect(copy.publish(false, true)).rejects.toThrow()
  await expect(copy.publish(true, false)).rejects.toThrow()
  expect(log).toEqual([])
  expect(await copy.inspect()).toBe(false)
  gate.allowed = true
  expect(await copy.inspect()).toBe(true)
  gate.allowed = false
  await expect(copy.publish(true, true)).rejects.toThrow()
  expect(log).toEqual(['offer', 'offer', 'offer'])
  expect(stored.size).toBe(0)
})

test('a binary receipt stays usable from the existing JSON cache and downloads stay opaque', async () => {
  const { copy, gate, stored, record, rpc } = fixture()
  gate.allowed = true
  rpc.create = async () => new Response(encode(record), { headers: { 'Content-Type': MEDIA_TYPE } })
  expect((await copy.publish(true, true)).cid).toBe(record.cid)
  expect(JSON.parse(await [...stored.values()][0].text())).toEqual(record)
  expect(await (await copy.download()).text()).toBe('test')
  rpc.read = rpc.create
  await expect(copy.download()).rejects.toThrow()
})

test('only the sealed receipt is retained and disabling publication never prevents unpinning', async () => {
  const { copy, other, gate, log, stored, record, rpc } = fixture()
  gate.allowed = true
  const view = await copy.publish(true, true)
  expect(view.cid).toBe(record.cid)
  expect(view).not.toHaveProperty('receipt')
  await expect(other.download()).rejects.toThrow()
  expect(await (await copy.download()).text()).toBe('test')
  expect(stored.size).toBe(1)
  for (const [key, blob] of stored) {
    expect(key).not.toContain(file.id)
    expect(JSON.parse(await blob.text())).toEqual(record)
  }
  gate.allowed = false
  expect(await copy.inspect()).toEqual(view)
  const remove = rpc.remove
  rpc.remove = async () => new Response(null, { status: 503 })
  await expect(copy.remove()).rejects.toThrow()
  expect(stored.size).toBe(1)
  rpc.remove = remove
  await copy.remove()
  expect(stored.size).toBe(0)
  expect(log).toEqual(['offer', 'pin', 'read', 'unpin'])
})

test('failed receipt writes trigger revocation, and expiry removes local data without network calls', async () => {
  const { copy, gate, clock, log, stored, store } = fixture()
  gate.allowed = true
  const put = store.put
  store.put = async () => {
    throw new Error('full')
  }
  await expect(copy.publish(true, true)).rejects.toThrow()
  expect(log).toEqual(['offer', 'pin', 'unpin'])
  store.put = put
  await copy.publish(true, true)
  clock.advance(60_000)
  await flush()
  expect(stored.size).toBe(0)
  await expect(copy.download()).rejects.toThrow()
  expect(log).toEqual(['offer', 'pin', 'unpin', 'offer', 'pin'])
})

test('bad receipts and unverified reads never yield a download or fall back to a hosted file', async () => {
  const { copy, gate, stored, rpc, record, log } = fixture()
  gate.allowed = true
  const create = rpc.create
  for (const bad of [
    { pin: '../other' },
    { cid: 'https://invalid' },
    { receipt: 'wrong' },
    { padded_size: 2 },
    { expires_at: 1 },
  ]) {
    rpc.create = async () => Response.json({ ...record, ...bad })
    await expect(copy.publish(true, true)).rejects.toThrow()
    expect(stored.size).toBe(0)
  }
  rpc.create = create
  await copy.publish(true, true)
  for (const invalid of [binary('too long'), binary('cut'), new Response('html')]) {
    rpc.read = async () => invalid
    await expect(copy.download()).rejects.toThrow()
  }
  rpc.read = async () => {
    gate.live = false
    return binary('test')
  }
  await expect(copy.download()).rejects.toThrow()
  expect(log.filter(x => x === 'pin')).toHaveLength(1)
})
