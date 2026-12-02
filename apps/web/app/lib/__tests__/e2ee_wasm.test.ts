import { afterEach, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { E2EE_MODULE, NO_E2EE, e2eeModule, loadE2ee, unloadE2ee, type E2eeWasm } from '../e2ee/wasm'
import { built } from './helpers/perms'

afterEach(unloadE2ee)

test('the encryption module loads lazily, once', async () => {
  let calls = 0
  const load = async () => {
    calls++
    return {} as E2eeWasm
  }
  expect(calls).toBe(0)
  const [a, b] = await Promise.all([loadE2ee(load), loadE2ee(load)])
  expect(calls).toBe(1)
  expect(a).toBe(b)
  expect(await loadE2ee(load)).toBe(a)
  expect(calls).toBe(1)
})

test('a failed load is tried again', async () => {
  const failed = await loadE2ee(() => Promise.reject(new Error('offline'))).then(
    () => null,
    (e: unknown) => e
  )
  expect(failed instanceof Error).toBe(true)
  let calls = 0
  await loadE2ee(async () => {
    calls++
    return {} as E2eeWasm
  })
  expect(calls).toBe(1)
})

test('a device without WebAssembly has no encryption', async () => {
  const refused = await e2eeModule('/wasm', () => false)().then(
    () => null,
    (e: unknown) => e
  )
  expect(refused).toEqual(new Error(NO_E2EE))
})

test('the built module names its version', async () => {
  const module = await loadE2ee(async () => {
    const started = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
      initSync: (init: { module: Uint8Array }) => unknown
    }
    started.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
    return started
  })
  expect(/^\d+\.\d+\.\d+$/.test(module.e2ee_version())).toBe(true)
})
