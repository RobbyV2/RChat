import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { ipfsActions } from '../ipfs_pins'
import type { BlobStore } from '../platform/blobs'

function fixture() {
  const clock = new ManualTime()
  const pin = {
    pin: 'a1'.repeat(16),
    cid: 'bafkrei' + 'a'.repeat(52),
    receipt: 'r'.repeat(115),
    padded_size: 67584,
    expires_at: clock.now() / 1000 + 60,
  }
  const verified = {
    piece_cid: 'bafkzcibcaaces3nobte6ezpp4wqan2age2s5yxcatzotcvobhgcmv5wi2xh5mbi',
    car_bytes: pin.padded_size + 98,
    verified_at: clock.now() / 1000,
  }
  const state = { live: true, offered: false, calls: 0, present: true }
  const unexpected = async (): Promise<never> => {
    throw new Error('No upload, download or unpin expected')
  }
  const store: BlobStore = {
    get: async () => (state.present ? new Blob([JSON.stringify(pin)]) : null),
    remove: async () => {
      state.present = false
    },
    put: unexpected,
    room: unexpected,
    clear: unexpected,
    create: unexpected,
  }
  const rpc = {
    allowed: async () => true,
    stagingAllowed: async () => state.offered,
    stage: async (id: string, receipt: string) => {
      expect(id).toBe(pin.pin)
      expect(receipt).toBe(pin.receipt)
      state.calls++
      return Response.json(verified)
    },
    read: unexpected,
    create: unexpected,
    remove: unexpected,
  }
  const actions = ipfsActions(
    store,
    clock,
    'filecoin:',
    { id: 'b2'.repeat(16), size: 100, message: 7, expires: null },
    () => state.live,
    rpc
  )
  return { actions, clock, pin, rpc, state, verified }
}

test('staging requires fresh approval for this pin and class, independently of IPFS consent', async () => {
  const { actions, pin, state, verified } = fixture()
  expect(await actions.canStage()).toBe(false)
  await expect(actions.stage(pin.cid, true, true)).rejects.toThrow()
  state.offered = true
  expect(await actions.canStage()).toBe(true)
  await expect(actions.stage(pin.cid, false, true)).rejects.toThrow()
  await expect(actions.stage(pin.cid, true, false)).rejects.toThrow()
  await expect(actions.stage('a different block', true, true)).rejects.toThrow()
  expect(state.calls).toBe(0)
  const result = await actions.stage(pin.cid, true, true)
  expect(result).toEqual(verified)
  expect(result).not.toHaveProperty('receipt')
  expect(state.calls).toBe(1)
  state.offered = false
  await expect(actions.stage(pin.cid, true, true)).rejects.toThrow()
  expect(state.calls).toBe(1)
})

test('mismatched framing, unrecognized replies, revocation and expiry never confirm staging', async () => {
  const { actions, clock, pin, rpc, state, verified } = fixture()
  state.offered = true
  for (const change of [
    { car_bytes: verified.car_bytes + 1 },
    { piece_cid: 'not-a-piece' },
    { verified_at: pin.expires_at },
    { receipt: pin.receipt },
  ]) {
    rpc.stage = async () => Response.json({ ...verified, ...change })
    await expect(actions.stage(pin.cid, true, true)).rejects.toThrow()
    expect(state.present).toBe(true)
  }
  rpc.stage = async () => {
    state.present = false
    return Response.json(verified)
  }
  await expect(actions.stage(pin.cid, true, true)).rejects.toThrow()
  state.present = true
  rpc.stage = async () => {
    clock.advance(61_000)
    return Response.json(verified)
  }
  await expect(actions.stage(pin.cid, true, true)).rejects.toThrow()
})
