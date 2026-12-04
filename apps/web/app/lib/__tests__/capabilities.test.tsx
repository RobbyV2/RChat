import 'fake-indexeddb/auto'
import { afterEach, beforeEach, describe, expect, jest, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { P2pExportOption, P2pImport } from '../../components/p2p/p2p_transfer'
import { SlowNote } from '../../components/passphrase_fields'
import { ProfanitySwitch } from '../../components/settings_menu'
import { paletteCtx } from '../actions/ctx'
import { paletteRow } from '../actions/palette'
import { actionById, defineAction, runAction } from '../actions/registry'
import { settingsActions } from '../actions/settings'
import { probe, probeWasm, unavailable, UNAVAILABLE } from '../capabilities'
import {
  Cancelled,
  kdfBounds,
  kdfFor,
  open,
  passwordKey,
  seal,
  SLOW_AFTER,
  SLOW_KDF,
  TransferError,
  whileSlow,
  type Kdf,
  type P2pSection,
} from '../p2p/transfer'
import { runKdfJob, type KdfReply } from '../p2p/kdf_job'
import { LOCAL } from '../p2p/limits'
import { shownPeer } from './shown_peer'
import { createP2pApp } from '../p2p/app/runtime'
import { testAccount } from './test_account'
import { P2pStore } from '../p2p/db'
import { capabilities, setCapabilities } from '../platform'
import { filterSwitch, maskProfanity, resetMasking, setMasking, type Matcher } from '../profanity'
import { useStore } from '../store'
import { drain, me } from './fixtures'
import { Hub, makeNode } from './p2p_net'

const g = globalThis as { WebAssembly?: unknown; localStorage: Storage }
const real = g.WebAssembly
const initial = useStore.getInitialState()

const fake: Matcher = text => text.replace(/darn/g, '****')
const counted = () => {
  const seen = { loads: 0 }
  return {
    seen,
    load: () => {
      seen.loads += 1
      return Promise.resolve(fake)
    },
  }
}

// Every test file of a run shares these: each test puts back what it found.
const wasm = Object.getOwnPropertyDescriptor(globalThis, 'WebAssembly')
let state = useStore.getState()
let first = { ...initial }
let written = new Map<string, string | null>()
let setItem = g.localStorage.setItem
let undefine = () => {}

beforeEach(() => {
  state = useStore.getState()
  first = { ...initial }
  written = new Map()
  const storage = g.localStorage
  setItem = storage.setItem
  storage.setItem = (key: string, value: string) => {
    if (!written.has(key)) written.set(key, storage.getItem(key))
    setItem.call(storage, key, value)
  }
  resetMasking()
  const filter = settingsActions.find(a => a.id === 'profanity')
  undefine = filter && !actionById('profanity') ? defineAction(filter) : () => {}
})

afterEach(() => {
  undefine()
  if (wasm) Object.defineProperty(globalThis, 'WebAssembly', wasm)
  setCapabilities(null)
  resetMasking()
  const storage = g.localStorage
  storage.setItem = setItem
  for (const [key, value] of written)
    if (value === null) storage.removeItem(key)
    else storage.setItem(key, value)
  Object.assign(initial, first)
  useStore.setState(state)
})

describe('the probe', () => {
  test('a realm that compiles and runs a module has WebAssembly', () => {
    expect(probeWasm()).toBe(true)
    expect(probe()).toEqual({ wasm: true })
  })

  test('with WebAssembly removed from the realm the probe says no', () => {
    delete g.WebAssembly
    expect(probeWasm()).toBe(false)
    expect(probe()).toEqual({ wasm: false })
    g.WebAssembly = undefined
    expect(probeWasm()).toBe(false)
    expect(probeWasm({})).toBe(false)
    expect(probeWasm({ WebAssembly: {} })).toBe(false)
  })

  test('a realm that refuses to compile (a content security policy) says no', () => {
    const Wasm = real as typeof WebAssembly
    class Refused {
      constructor() {
        throw new Wasm.CompileError('Wasm code generation disallowed by embedder')
      }
    }
    expect(probeWasm({ WebAssembly: { Module: Refused, Instance: Wasm.Instance } })).toBe(false)
    class Dead {
      constructor() {
        throw new Error('no instances')
      }
    }
    expect(probeWasm({ WebAssembly: { Module: Wasm.Module, Instance: Dead } })).toBe(false)
  })

  test('the user agent is never asked', () => {
    const nav = Object.getOwnPropertyDescriptor(globalThis, 'navigator')
    Object.defineProperty(globalThis, 'navigator', {
      configurable: true,
      get: () => {
        throw new Error('read the user agent')
      },
    })
    try {
      expect(probeWasm()).toBe(true)
      delete g.WebAssembly
      expect(probeWasm()).toBe(false)
    } finally {
      if (nav) Object.defineProperty(globalThis, 'navigator', nav)
      else delete (globalThis as { navigator?: unknown }).navigator
    }
  })

  test('the page probes once and keeps the answer', () => {
    expect(capabilities()).toEqual({ wasm: true })
    delete g.WebAssembly
    expect(capabilities()).toEqual({ wasm: true })
    setCapabilities(null)
    expect(capabilities()).toEqual({ wasm: false })
    g.WebAssembly = real
    expect(capabilities()).toEqual({ wasm: false })
    setCapabilities({ wasm: true })
    expect(capabilities().wasm).toBe(true)
  })

  test('every feature that is turned off says the same line first', () => {
    expect(UNAVAILABLE).toBe('Not available on this device')
    expect(unavailable('Why.')).toBe('Not available on this device. Why.')
  })
})

describe('the profanity filter without WebAssembly', () => {
  test('the matcher is never loaded and nothing is masked', async () => {
    setCapabilities({ wasm: false })
    const { seen, load } = counted()
    expect(await setMasking(true, load)).toBe(false)
    expect(seen.loads).toBe(0)
    expect(maskProfanity('darn it')).toBe('darn it')
    setCapabilities({ wasm: true })
    expect(await setMasking(true, load)).toBe(true)
    expect(seen.loads).toBe(1)
    expect(maskProfanity('darn it')).toBe('**** it')
  })

  test('the switch shows off, with the line and one reason', () => {
    expect(filterSwitch(true, true, false)).toEqual({ on: true, usable: true, note: null })
    expect(filterSwitch(true, false, false)).toEqual({ on: false, usable: true, note: null })
    const none = filterSwitch(false, true, false)
    expect([none.on, none.usable]).toEqual([false, false])
    expect(none.note).toBe(
      "Not available on this device. The filter needs WebAssembly, which this browser can't run here."
    )
    expect(filterSwitch(false, true, true)).toEqual(none)
    expect(filterSwitch(false, false, false)).toEqual(none)
    const failed = filterSwitch(true, true, true)
    expect([failed.on, failed.usable]).toEqual([false, true])
    expect(failed.note).toBe(
      'The filter could not be loaded. Check your connection, then turn it on again or reload.'
    )
  })

  test('the account keeps its choice, the page shows it off and masks nothing', async () => {
    setCapabilities({ wasm: false })
    useStore.setState({ me: me('alice'), guest: false })
    useStore.getState().setProfanityOn(true)
    await drain()
    const s = useStore.getState()
    expect([s.profanityOn, s.profanityReady]).toEqual([true, false])
    Object.assign(initial, {
      me: me('alice'),
      profanityOn: true,
      profanityFailed: s.profanityFailed,
    })
    const html = renderToStaticMarkup(<ProfanitySwitch />)
    expect(html).toContain('aria-checked="false"')
    expect(html).toContain('disabled=""')
    expect(html).toContain('Not available on this device. The filter needs WebAssembly')
    expect(html.includes('Couldn')).toBe(false)
  })

  test('with WebAssembly the switch is on and enabled', () => {
    setCapabilities({ wasm: true })
    Object.assign(initial, { me: me('alice'), profanityOn: true, profanityFailed: false })
    const html = renderToStaticMarkup(<ProfanitySwitch />)
    expect(html).toContain('aria-checked="true"')
    expect(html.includes('disabled=""')).toBe(false)
    expect(html.includes('Not available')).toBe(false)
  })

  test('a filter that failed to load shows off and can be tried again', () => {
    setCapabilities({ wasm: true })
    Object.assign(initial, { me: me('alice'), profanityOn: true, profanityFailed: true })
    const html = renderToStaticMarkup(<ProfanitySwitch />)
    expect(html).toContain('aria-checked="false"')
    expect(html.includes('disabled=""')).toBe(false)
    expect(html).toContain('The filter could not be loaded. Check your connection')
    expect(html.includes('Not available')).toBe(false)
  })

  test('the palette row reads off, says why, and does not toggle', async () => {
    setCapabilities({ wasm: false })
    useStore.setState({
      me: me('alice'),
      guest: false,
      profanityOn: true,
      profanityFailed: false,
    })
    const action = actionById('profanity')
    if (!action) throw new Error('no profanity action')
    const row = paletteRow(action, paletteCtx(useStore.getState()))
    expect([row.title, row.subtitle]).toEqual([
      'Turn on the profanity filter',
      'Not available on this device',
    ])
    await runAction('profanity', paletteCtx(useStore.getState()))
    await drain()
    expect(useStore.getState().profanityOn).toBe(true)
    expect(useStore.getState().error).toContain('Not available on this device. The filter needs')
    setCapabilities({ wasm: true })
    const able = paletteRow(action, paletteCtx(useStore.getState()))
    expect([able.title, able.subtitle]).toEqual(['Turn off the profanity filter', undefined])
  })
})

describe('P2P passphrase protection without WebAssembly', () => {
  const LINE = 'This can take a minute or two on this device.'
  const PASS = 'päss phrase \u{1f511} long enough'
  const SALT = new Uint8Array(16).map((_, i) => i * 7 + 1)
  const SMALL: Kdf = { alg: 'argon2id', m: 1024, t: 1, p: 1 }
  const LOOSE = { min: { m: 8, t: 1, p: 1 }, max: kdfBounds(LOCAL.transfer).max }
  const hex = (b: Uint8Array) => Array.from(b, x => x.toString(16).padStart(2, '0')).join('')
  const refusal = (p: Promise<unknown>) =>
    p.then(
      () => null,
      (e: unknown) => e
    )

  const spawn = () =>
    new Worker(new URL('../p2p/p2p.worker.ts', import.meta.url), { type: 'module' })
  const password = () => new TextEncoder().encode(PASS.normalize('NFC'))
  const text = (s: string) => new TextEncoder().encode(s)

  test('the key is argon2id through the crypto module, the same on the page and in a worker', async () => {
    // The reference answer of m=256 KiB, t=2, p=1 (the crate's vectors).
    const reference = '9dfeb910e80bad0311fee20f9c0e2b12c17987b4cac90c2ef54d5b3021c68bfe'
    const small = { m: 256, t: 2, p: 1 }
    expect(hex(await passwordKey(text('password'), text('somesalt'), small, {}, null))).toBe(
      reference
    )
    expect(hex(await passwordKey(text('password'), text('somesalt'), small, {}, spawn))).toBe(
      reference
    )
    const mobile = kdfFor(LOCAL.transfer, true)
    const onPage = await passwordKey(password(), SALT, mobile, {}, null)
    expect(hex(await passwordKey(password(), SALT, mobile, {}, spawn))).toBe(hex(onPage))
  }, 120_000)

  test('a file sealed without WebAssembly opens with it, and the other way round', async () => {
    const plain = new Uint8Array([1, 2, 3, 250])
    setCapabilities({ wasm: false })
    const slow = await seal(plain, PASS, SMALL)
    expect(Array.from(await open(slow, PASS, LOOSE))).toEqual(Array.from(plain))
    setCapabilities({ wasm: true })
    expect(Array.from(await open(slow, PASS, LOOSE))).toEqual(Array.from(plain))
    const fast = await seal(plain, PASS, SMALL)
    setCapabilities({ wasm: false })
    expect(Array.from(await open(fast, PASS, LOOSE))).toEqual(Array.from(plain))
    const wrong = await refusal(open(fast, `${PASS}!`, LOOSE))
    expect((wrong as Error).message).toBe('Wrong passphrase, or the file was changed')
  })

  test('the worker job gives the key, wipes the password, and reports a refusal', async () => {
    const replies: KdfReply[] = []
    const mine = password()
    await runKdfJob({ id: 7, kdf: { password: mine, salt: SALT, ...SMALL }, base: '' }, m =>
      replies.push(m)
    )
    const [reply] = replies
    if (!reply || !('key' in reply)) throw new Error('no key')
    expect(hex(reply.key)).toBe(hex(await passwordKey(password(), SALT, SMALL, {}, null)))
    expect([replies.length, reply.id, mine.every(b => b === 0)]).toEqual([1, 7, true])
    const refused: KdfReply[] = []
    await runKdfJob(
      { id: 8, kdf: { password: password(), salt: SALT, m: 1024, t: 1, p: 0 }, base: '' },
      m => refused.push(m)
    )
    expect(refused.length).toBe(1)
    expect('err' in refused[0]).toBe(true)
  })

  test('a stop ends the work in a worker at once, and a stopped export or unlock never starts', async () => {
    let terminated = 0
    const watched = () => {
      const w = spawn()
      const end = w.terminate.bind(w)
      w.terminate = () => {
        terminated += 1
        end()
      }
      return w
    }
    const ctl = new AbortController()
    const work = passwordKey(
      password(),
      SALT,
      { m: 65536, t: 40, p: 1 },
      { signal: ctl.signal },
      watched
    )
    setTimeout(() => ctl.abort(), 30)
    expect((await refusal(work)) instanceof Cancelled).toBe(true)
    expect(terminated).toBe(1)
    const c = new AbortController()
    c.abort()
    const sealed = await refusal(seal(new Uint8Array([1]), PASS, SMALL, { signal: c.signal }))
    expect(sealed instanceof Cancelled && sealed instanceof TransferError).toBe(true)
    const section = await seal(new Uint8Array([1]), PASS, SMALL)
    expect(
      (await refusal(open(section, PASS, LOOSE, { signal: c.signal }))) instanceof Cancelled
    ).toBe(true)
    let spawned = 0
    const counted = () => {
      spawned += 1
      return spawn()
    }
    const never = passwordKey(password(), SALT, SMALL, { signal: c.signal }, counted)
    expect((await refusal(never)) instanceof Cancelled).toBe(true)
    expect(spawned).toBe(0)
  }, 60_000)

  test('where the worker cannot start or breaks, the page makes the key itself', async () => {
    const want = hex(await passwordKey(password(), SALT, SMALL, {}, null))
    const refusedToStart = () => {
      throw new Error('no workers here')
    }
    expect(hex(await passwordKey(password(), SALT, SMALL, {}, refusedToStart))).toBe(want)
    const made: { terminated: number }[] = []
    const broken = () => {
      const w = {
        onmessage: null as unknown,
        onerror: null as (() => void) | null,
        terminated: 0,
        postMessage: () => queueMicrotask(() => w.onerror?.()),
        terminate: () => {
          w.terminated += 1
        },
      }
      made.push(w)
      return w as unknown as Worker
    }
    expect(hex(await passwordKey(password(), SALT, SMALL, {}, broken))).toBe(want)
    expect(made.map(w => w.terminated)).toEqual([1])
  })

  test('the export option and the import say nothing up front about a slow key', () => {
    const pass = { pass: '', again: '', files: false }
    const section = { v: 1 } as unknown as P2pSection
    Object.assign(initial, { me: me('alice') })
    shownPeer()
    for (const wasm of [false, true]) {
      setCapabilities({ wasm })
      const option = renderToStaticMarkup(
        <P2pExportOption on onToggle={() => {}} value={pass} onChange={() => {}} />
      )
      expect(option).toContain('checked=""')
      expect(option.includes('disabled=""')).toBe(false)
      expect(option).toContain('placeholder="Passphrase (at least 10 characters)"')
      const html = renderToStaticMarkup(<P2pImport section={section} />)
      expect(html).toContain('placeholder="Passphrase"')
      for (const shown of [option, html])
        expect([wasm, shown.includes(LINE), shown.includes('Not available')]).toEqual([
          wasm,
          false,
          false,
        ])
    }
  })

  test('the slow line shows once the work has run 2 seconds, until it ends', async () => {
    expect(SLOW_KDF).toBe(LINE)
    expect(renderToStaticMarkup(<SlowNote />)).toContain(`role="status"`)
    expect(renderToStaticMarkup(<SlowNote />)).toContain(LINE)
    jest.useFakeTimers()
    try {
      const run = <T,>(work: Promise<T>) => {
        const seen: boolean[] = []
        const out = whileSlow(work, on => seen.push(on)).then(
          value => ({ value }),
          (error: unknown) => ({ error })
        )
        return { seen, out }
      }
      const later = () => {
        const hooks = {} as { finish: (key: string) => void; fail: (e: unknown) => void }
        const work = new Promise<string>((finish, fail) => Object.assign(hooks, { finish, fail }))
        return { work, ...hooks }
      }
      // Quick work: the line never shows.
      const first = later()
      const quick = run(first.work)
      jest.advanceTimersByTime(1500)
      first.finish('key')
      expect(await quick.out).toEqual({ value: 'key' })
      jest.advanceTimersByTime(5000)
      expect(quick.seen).toEqual([false])
      // Slow work: not before 2 seconds, then until it ends.
      const second = later()
      const slow = run(second.work)
      jest.advanceTimersByTime(SLOW_AFTER - 1)
      await drain()
      expect(slow.seen).toEqual([])
      jest.advanceTimersByTime(1)
      expect(slow.seen).toEqual([true])
      jest.advanceTimersByTime(60_000)
      expect(slow.seen).toEqual([true])
      second.finish('key')
      expect(await slow.out).toEqual({ value: 'key' })
      expect(slow.seen).toEqual([true, false])
      // Failed or cancelled work clears it too, and the error passes through.
      for (const error of [new Cancelled(), new Error('out of memory')]) {
        const third = later()
        const stopped = run(third.work)
        jest.advanceTimersByTime(SLOW_AFTER)
        expect(stopped.seen).toEqual([true])
        third.fail(error)
        expect(await stopped.out).toEqual({ error })
        expect(stopped.seen).toEqual([true, false])
      }
    } finally {
      jest.useRealTimers()
    }
  })

  test('a Cancel once the key is made drops the export and leaves sending on', async () => {
    const realWindow = Object.getOwnPropertyDescriptor(globalThis, 'window')
    delete (globalThis as { window?: unknown }).window
    setCapabilities({ wasm: false })
    const username = `cancel-${Math.random().toString(36).slice(2)}`
    const owner = testAccount(username)
    const app = createP2pApp(owner, 'main')
    const { p2pAccount, p2pTransfer, useP2p, dbFor } = app
    const made = await makeNode(new Hub(), 'carol', { db: dbFor(username) })
    made.node.stop()
    made.store.close()
    try {
      await p2pAccount(username)
      const stored = async () => {
        const s = await P2pStore.create(dbFor(username))
        const self = await s.self()
        s.close()
        return [self?.moving ?? null, self?.exported ?? null]
      }
      // Cancel once the key is made (when it is imported for sealing): nothing is written.
      const ctl = new AbortController()
      const subtle = crypto.subtle as unknown as { importKey: (...a: unknown[]) => unknown }
      const importKey = subtle.importKey
      subtle.importKey = (...args: unknown[]) => {
        ctl.abort()
        return importKey.apply(crypto.subtle, args)
      }
      let dropped: unknown
      try {
        dropped = await refusal(
          p2pTransfer.exportSection(PASS, SMALL, false, { signal: ctl.signal })
        )
      } finally {
        subtle.importKey = importKey
      }
      expect(dropped instanceof Cancelled).toBe(true)
      expect(useP2p.getState().movingAt).toBeNull()
      expect(await stored()).toEqual([null, null])
      // Without a Cancel, sending pauses.
      const done = await p2pTransfer.exportSection(PASS, SMALL, false, {})
      expect(done.section.kdf).toEqual(SMALL)
      expect(useP2p.getState().movingAt).not.toBeNull()
      expect((await stored()).every(x => x !== null)).toBe(true)
    } finally {
      app.dispose()
      if (realWindow) Object.defineProperty(globalThis, 'window', realWindow)
    }
  }, 60_000)
})
