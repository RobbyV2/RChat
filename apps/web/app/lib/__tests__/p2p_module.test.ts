import { afterAll, beforeEach, describe, expect, test } from 'bun:test'
import { existsSync, readFileSync, statSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { appModule } from '../api/assets'
import { UNAVAILABLE } from '../capabilities'
import {
  core,
  loaded,
  NO_P2P,
  P2P_MODULE,
  p2pModule,
  postWithCore,
  ready,
  unload,
} from '../p2p/core_load'
import { fit } from '../p2p/limits'
import { p2pWasm } from './helpers/p2p_core'
import { built, WASM } from './helpers/perms'

// Every other test file has the core loaded (helpers/p2p_preload.ts), so this one starts each
// test without it and leaves it loaded.
beforeEach(unload)
afterAll(() => ready(p2pWasm))

describe('the P2P core is its own module', () => {
  test('the module stays under its size', () => {
    // The forum projection adds a bounded amount of parity data to the core. Keep the module
    // below 4.1 MB so the lazy module remains lightweight on first load.
    expect(statSync(built(`${P2P_MODULE}_bg.wasm`)).size).toBeLessThan(4_100_000)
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

  test('the first job shares compiled code only with a worker of the same build', async () => {
    const base = pathToFileURL(WASM).href
    const module = await WebAssembly.compile(
      new Uint8Array(readFileSync(built(P2P_MODULE + '_bg.wasm')))
    )
    await ready(p2pModule(base, undefined, module))
    const seen: unknown[] = []
    const worker = { postMessage: (request: unknown) => void seen.push(request) }
    postWithCore(worker, { base: '/other', id: 0 })
    postWithCore(worker, { base, id: 1 })
    postWithCore(worker, { base, id: 2 })
    expect(seen).toEqual([
      { base: '/other', id: 0 },
      { base, id: 1, compiled: module },
      { base, id: 2 },
    ])
    const legacy = {
      postMessage(request: unknown) {
        if (request && typeof request === 'object' && 'compiled' in request)
          throw new DOMException('unsupported', 'DataCloneError')
        seen.push(request)
      },
    }
    postWithCore(legacy, { base, id: 3 })
    expect(seen.at(-1)).toEqual({ base, id: 3 })
    unload()
    postWithCore({ ...worker }, { base, id: 4 })
    expect(seen.at(-1)).toEqual({ base, id: 4 })
  })

  test('the app can compile a streamed or generically served module, and retries failed loads', async () => {
    const original = globalThis.fetch
    const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])
    try {
      globalThis.fetch = (async () => new Response(null, { status: 404 })) as typeof fetch
      await expect(appModule('/wasm/core.wasm')).rejects.toThrow('did not load')
      for (const type of ['application/wasm', 'application/octet-stream']) {
        globalThis.fetch = (async () =>
          new Response(bytes, { headers: { 'Content-Type': type } })) as typeof fetch
        expect((await appModule('/wasm/core.wasm')) instanceof WebAssembly.Module).toBe(true)
      }
    } finally {
      globalThis.fetch = original
    }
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
