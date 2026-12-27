import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { readAnchor } from '../address_card'
import { NETWORK_MODULE, type NetworkRules } from '../network_rules'
import { built, wasmBuild } from './helpers/perms'

const expected = 'bafkrei' + 'a'.repeat(52)
const blob = new Blob([Uint8Array.of(7, 8, 9)])
const summary = {
  primary: 'https://chat.example',
  instance: 'example',
  signer: 'key',
  sequence: '18446744073709551615',
  release: 'local',
  client: 'cid',
  selfBuilt: true,
}

test('the device checks the independent anchor CID, exact file and clock before displaying metadata', async () => {
  const got = await readAnchor(' ' + expected + ' ', blob, (cid, bytes, now) => {
    expect(cid).toBe(expected)
    expect([...bytes]).toEqual([7, 8, 9])
    expect(Number.isSafeInteger(now)).toBe(true)
    return JSON.stringify(summary)
  })
  expect(got).toEqual(summary)
})

test('a verification failure and an unreadable result both stay closed', async () => {
  for (const result of [undefined, 'bad', '{}', JSON.stringify({ ...summary, sequence: 42 })]) {
    await expect(readAnchor(expected, blob, () => result)).rejects.toThrow('invalid')
  }
})

test('an invalid pin and oversized or empty files are refused before verification', async () => {
  let called = 0
  const check = () => {
    called++
    return JSON.stringify(summary)
  }
  for (const cid of [
    '',
    expected.slice(1),
    expected.toUpperCase(),
    expected + 'x',
    'https://chat.example',
  ]) {
    await expect(readAnchor(cid, blob, check)).rejects.toThrow('CID')
  }
  for (const file of [new Blob([]), new Blob([new Uint8Array(65537)])]) {
    await expect(readAnchor(expected, file, check)).rejects.toThrow('64 KiB')
  }
  expect(called).toBe(0)
})

test('only the on-demand network module loads the card verifier and mesh codec', async () => {
  const shared = await wasmBuild()
  const network = (await import(built(`${NETWORK_MODULE}.js`))) as NetworkRules & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  network.initSync({ module: readFileSync(built(`${NETWORK_MODULE}_bg.wasm`)) })
  for (const method of ['address_anchor', 'mesh_text_budget', 'mesh_rate_secs'] as const) {
    expect(method in shared).toBe(false)
    expect(typeof network[method]).toBe('function')
  }
  expect(network.mesh_text_budget('hello', '')).toBe(171)
  await expect(readAnchor(expected, blob, network.address_anchor)).rejects.toThrow('invalid')
})
