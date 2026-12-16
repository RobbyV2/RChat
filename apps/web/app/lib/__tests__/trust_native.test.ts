import { describe, expect, test } from 'bun:test'
import { nativePath } from '../platform/native_solver'
import type { Invoke, InvokeArgs } from '../platform/desktop'
import { Solver, type Candidate, type PathSolver } from '../trust/pick'
import { PathFailed, SolveAborted } from '../trust/pool'
import type { Progress, Puzzle } from '../trust/solve_js'

const ORIGIN = 'https://chat.example.com'
const PUZZLE: Puzzle = { challenge: 'c1.1.native.tag', k: 2, target: '72057594037927936' }
const ANSWER = { nonces: 'ab'.repeat(16), tries: 9000, elapsed_ms: 12, threads: 3 }

interface Shell {
  calls: { cmd: string; args?: InvokeArgs }[]
  emit: (payload: unknown) => void
  listening: () => number
  call: Invoke
  register: (event: string, cb: (payload?: unknown) => void) => Promise<() => void>
}

const shell = (solve: (args: Record<string, unknown>) => Promise<unknown>): Shell => {
  const calls: Shell['calls'] = []
  const listeners = new Set<(payload?: unknown) => void>()
  return {
    calls,
    emit: payload => listeners.forEach(cb => cb(payload)),
    listening: () => listeners.size,
    call: (async (cmd: string, args?: InvokeArgs) => {
      calls.push({ cmd, args })
      if (cmd === 'pow_solve') return solve(args as Record<string, unknown>)
      return undefined
    }) as Invoke,
    register: async (event, cb) => {
      expect(event).toBe('pow-progress')
      listeners.add(cb)
      return () => void listeners.delete(cb)
    },
  }
}

const failure = (p: Promise<unknown>) =>
  p.then(
    () => null,
    (e: unknown) => e
  )

const started = async (s: Shell): Promise<PathSolver> => {
  const path = await nativePath(s.call, s.register)()
  if (!path) throw new Error('no native path')
  return path
}

describe('the native solver', () => {
  test('asks the shell, hears its own progress only, and reads the answer', async () => {
    const s: Shell = shell(async args => {
      s.emit({ id: Number(args.id) + 1, solved: 9, tries: 9 })
      s.emit({ id: args.id, solved: 1, tries: 4096 })
      s.emit({ id: args.id, solved: 'x', tries: 1 })
      return ANSWER
    })
    const seen: Progress[] = []
    const solved = await (
      await started(s)
    ).solve(PUZZLE, { threads: 3, onProgress: p => seen.push(p) })
    expect(solved).toEqual({ nonces: ANSWER.nonces, tries: 9000, elapsedMs: 12, threads: 3 })
    expect(seen).toEqual([{ solved: 1, tries: 4096 }])
    expect(s.calls[0].cmd).toBe('pow_solve')
    expect(s.calls[0].args).toMatchObject({ ...PUZZLE, threads: 3 })
    expect(s.listening()).toBe(0)
  })

  test('a shell without the command fails the path, and the next path solves', async () => {
    const s = shell(async () => {
      throw 'Command pow_solve not found'
    })
    expect((await failure((await started(s)).solve(PUZZLE, {}))) instanceof PathFailed).toBe(true)
    const next: Candidate = {
      path: 'js-main',
      start: async () => ({
        solve: async () => ({ nonces: 'js', tries: 1, elapsedMs: 1, threads: 1 }),
        close: () => {},
      }),
    }
    const picker = new Solver([{ path: 'native', start: nativePath(s.call, s.register) }, next])
    expect((await picker.solve(ORIGIN, PUZZLE)).nonces).toBe('js')
    expect(picker.path(ORIGIN)).toBe('js-main')
  })

  test('an answer that is not a solution fails the path', async () => {
    const s = shell(async () => ({ nonces: 7 }))
    expect((await failure((await started(s)).solve(PUZZLE, {}))) instanceof PathFailed).toBe(true)
  })

  test('cancel asks the shell to stop that solve, and the solve ends as cancelled', async () => {
    const abort = new AbortController()
    const stopped: unknown[] = []
    let refuse: (why: string) => void = () => {}
    const s = shell(args => {
      const running = new Promise((_, reject) => {
        refuse = why => {
          stopped.push(args.id)
          reject(why)
        }
      })
      abort.abort()
      return running
    })
    const call = s.call
    const path = await nativePath(
      (async (cmd: string, args?: InvokeArgs) => {
        const answer = call(cmd, args)
        if (cmd === 'pow_cancel') refuse('cancelled')
        return answer
      }) as Invoke,
      s.register
    )()
    const ended = await failure(path!.solve(PUZZLE, { signal: abort.signal }))
    expect(ended instanceof SolveAborted).toBe(true)
    const asked = s.calls.find(c => c.cmd === 'pow_solve')?.args as { id: number }
    expect(s.calls.find(c => c.cmd === 'pow_cancel')?.args).toEqual({ id: asked.id })
    expect(stopped).toEqual([asked.id])
  })

  test('a solve cancelled before it starts never reaches the shell', async () => {
    const s = shell(async () => ANSWER)
    const abort = new AbortController()
    const solving = (await started(s)).solve(PUZZLE, { signal: abort.signal })
    abort.abort()
    expect((await failure(solving)) instanceof SolveAborted).toBe(true)
    expect(s.calls).toEqual([])
  })
})
