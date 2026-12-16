import { afterAll, beforeEach, describe, expect, test } from 'bun:test'
import { existsSync, statSync } from 'node:fs'
import { UNAVAILABLE } from '../capabilities'
import { core, loaded, NO_P2P, P2P_MODULE, p2pModule, ready, unload } from '../p2p/core_load'
import { fit } from '../p2p/limits'
import { p2pWasm } from './helpers/p2p_core'
import { built } from './helpers/perms'

// Every other test file has the core loaded (helpers/p2p_preload.ts), so this one starts each
// test without it and leaves it loaded.
beforeEach(unload)
afterAll(() => ready(p2pWasm))

describe('the P2P core is its own module', () => {
  test('the module stays under its size', () => {
    expect(statSync(built(`${P2P_MODULE}_bg.wasm`)).size).toBeLessThan(4_000_000)
  })

  test('it has no JavaScript build', () => {
    expect(existsSync(built(`${P2P_MODULE}.js`))).toBe(true)
    expect(existsSync(built(`${P2P_MODULE}.js`).replace(/\.js$/, '_js.js'))).toBe(false)
  })

  test('nothing of it runs before it is loaded', async () => {
    expect(loaded()).toBe(false)
    expect(() => core()).toThrow(NO_P2P)
    await ready(p2pWasm)
    expect(loaded()).toBe(true)
    expect(core().p2pVersion()).toMatch(/^\d+\.\d+\.\d+$/)
  })

  test('a device without WebAssembly is told P2P is not available, and can try again', async () => {
    expect(NO_P2P.startsWith(UNAVAILABLE)).toBe(true)
    const without = p2pModule('/wasm', () => false)
    expect(
      await ready(without).then(
        () => null,
        (e: Error) => e.message
      )
    ).toBe(NO_P2P)
    expect(loaded()).toBe(false)
    await ready(p2pWasm)
    expect(loaded()).toBe(true)
  })

  test('the module cuts a limit as the registry does', async () => {
    await ready(p2pWasm)
    for (const [name, value] of [
      ['session.pingMs', 1],
      ['session.pingMs', 20_000.5],
      ['share.room', 0.5],
      ['session.nope', 1],
    ] as const)
      expect(core().limitFit(name, value) ?? null).toBe(fit(name, value))
  })
})
