import { afterEach, describe, expect, test } from 'bun:test'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { memoryStorage } from './fixtures'
import { own } from './helpers/fixture'
import { SOLVER_DEVICE_DEFAULTS, noted, solverDevice, type SolverDevice } from '../trust/device'
import { deviceSolver } from '../platform/solver'
import { webSolver } from '../platform/web_solver'
import type { Candidate, PathSolver, SolverPath } from '../trust/pick'
import { seedOf, type Puzzle, type Solved } from '../trust/solve_js'

const ROOT = fileURLToPath(new URL('../../../../..', import.meta.url))
const WASM = readFileSync(join(ROOT, 'apps/web/public/pow/rchat_pow.wasm'))
const ORIGIN = 'https://chat.example.com'
// 16 sub-puzzles at a work of 2^12.
const SMALL: Puzzle = { challenge: 'c1.1.solver-test.tag', k: 16, target: '72057594037927936' }

const verified = (p: Puzzle, solved: Solved) => {
  const seed = Buffer.from(seedOf(p.challenge))
  const nonces = solved.nonces.match(/.{16}/g) ?? []
  return (
    nonces.length === p.k &&
    nonces.every((h, sub) => {
      const input = Buffer.concat([
        Buffer.from('rchat-pow1'),
        seed,
        Buffer.from([sub]),
        Buffer.from(h, 'hex'),
      ])
      return createHash('sha256').update(input).digest().readBigUInt64BE(0) < BigInt(p.target)
    })
  )
}

afterEach(() => memoryStorage.clear())

describe('the device settings', () => {
  test('nothing saved, bad JSON, another version or a wrong field read as the defaults', () => {
    expect(solverDevice.read()).toEqual(SOLVER_DEVICE_DEFAULTS)
    for (const raw of [
      '{',
      'null',
      JSON.stringify({ ...SOLVER_DEVICE_DEFAULTS, v: 2 }),
      JSON.stringify({ ...SOLVER_DEVICE_DEFAULTS, v: 1, speed: 'turbo' }),
      JSON.stringify({ ...SOLVER_DEVICE_DEFAULTS, v: 1, lastMs: -1 }),
      JSON.stringify({ ...SOLVER_DEVICE_DEFAULTS, v: 1, renewAhead: 'yes' }),
    ]) {
      memoryStorage.setItem(solverDevice.key(), raw)
      expect(solverDevice.read()).toEqual(SOLVER_DEVICE_DEFAULTS)
    }
  })

  test('what is written reads back', () => {
    const kept: SolverDevice = {
      speed: 'half',
      renewAhead: false,
      lastMs: 412,
      lastAt: 1_700_000_000_000,
      path: 'js-workers',
      rate: 2_000_000,
    }
    expect(solverDevice.write(kept)).toBe(true)
    expect(solverDevice.read()).toEqual(kept)
  })

  test('a check notes its time, and its path and rate when it measured them', () => {
    const before = { ...SOLVER_DEVICE_DEFAULTS, path: 'wasm-workers' as const, rate: 5 }
    expect(noted(before, { ms: 412.4, at: 9, path: null, rate: null })).toEqual({
      ...before,
      lastMs: 412,
      lastAt: 9,
    })
    expect(noted(before, { ms: 3, at: 9, path: 'js-main', rate: 0 })).toMatchObject({
      path: 'js-main',
      rate: 5,
    })
  })
})

const SOLVED: Solved = { nonces: 'aa', tries: 4_000, elapsedMs: 2, threads: 1 }

const fakePath = (path: SolverPath, asked: number[]): Candidate => ({
  path,
  start: async () => {
    const solver: PathSolver = {
      solve: async (_puzzle, opts) => {
        asked.push(opts.threads ?? -1)
        return SOLVED
      },
      close: () => {},
    }
    return solver
  },
})

describe('the solver of a device', () => {
  const made = (cores: number) => {
    const asked: number[] = []
    const built: number[] = []
    let now = 1000
    const solver = deviceSolver({
      candidates: threads => {
        built.push(threads)
        return [fakePath('wasm-workers', asked)]
      },
      cores: () => cores,
      device: solverDevice,
      now: () => (now += 5),
    })
    return { solver, asked, built }
  }

  test('keeps the path, the rate and the time of each check in the device settings', async () => {
    const { solver } = made(8)
    expect(solver.rate()).toBeNull()
    await solver.solve(ORIGIN, SMALL)
    expect(solver.path(ORIGIN)).toBe('wasm-workers')
    expect(solverDevice.read()).toMatchObject({
      path: 'wasm-workers',
      rate: 2_000_000,
      lastMs: 5,
    })
  })

  test('the rate measured before is the estimate until this run has its own', () => {
    solverDevice.write({ ...SOLVER_DEVICE_DEFAULTS, rate: 1234 })
    expect(made(8).solver.rate()).toBe(1234)
  })

  test('threads follow the puzzle speed, and a hidden socket check takes one core', async () => {
    const { solver, asked, built } = made(8)
    await solver.solve(ORIGIN, SMALL)
    solverDevice.write({ ...solverDevice.read(), speed: 'half' })
    await solver.solve(ORIGIN, SMALL)
    solverDevice.write({ ...solverDevice.read(), speed: 'one' })
    await solver.solve(ORIGIN, SMALL)
    solverDevice.write({ ...solverDevice.read(), speed: 'all-but-one' })
    await solver.solve(ORIGIN, SMALL, { oneCore: true })
    expect(asked).toEqual([7, 4, 1, 1])
    expect(built).toEqual([7])
    expect(solver.threads()).toBe(7)
  })
})

// Each run takes away what a device may lack, solves through the browser adapter, and checks
// the solution and the path it took.
describe('the web adapter', () => {
  const without = (name: 'WebAssembly' | 'Worker') => {
    const real = Object.getOwnPropertyDescriptor(globalThis, name)
    own(Reflect.deleteProperty(globalThis, name), () => {
      if (real) Object.defineProperty(globalThis, name, real)
    })
  }
  const solveWith = async () => {
    const solver = own(webSolver({ wasm: async () => Uint8Array.from(WASM) }), s => s.close())
    const solved = await solver.solve(ORIGIN, SMALL)
    expect(verified(SMALL, solved)).toBe(true)
    return solver.path(ORIGIN)
  }

  test('with WebAssembly and workers it solves in wasm workers', async () => {
    expect(await solveWith()).toBe('wasm-workers')
    expect(solverDevice.read().path).toBe('wasm-workers')
  })

  test('without WebAssembly it solves in JavaScript workers', async () => {
    without('WebAssembly')
    expect(await solveWith()).toBe('js-workers')
  })

  test('without Worker it solves on the main thread', async () => {
    without('Worker')
    expect(await solveWith()).toBe('js-main')
  })

  test('without either it still solves, on the main thread', async () => {
    without('WebAssembly')
    without('Worker')
    expect(await solveWith()).toBe('js-main')
    expect(solverDevice.read().path).toBe('js-main')
  })
})
