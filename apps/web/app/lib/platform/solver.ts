import { Solver as PathPicker, threadsFor, type Candidate, type SolverPath } from '../trust/pick'
import { noted, type SolverDevice } from '../trust/device'
import type { Progress, Puzzle, Solved } from '../trust/solve_js'

// The device's proof-of-work solver. Each platform gives the paths it has (the shell's native
// command, wasm or JavaScript in workers, JavaScript on the main thread); the solver tries them
// best first, keeps what each check measured in the device's settings, and uses as many cores
// as the device's puzzle speed allows.

export interface SolveOptions {
  onProgress?: (p: Progress) => void
  signal?: AbortSignal
  // Awaited between chunks: the solve queue's turn.
  turn?: () => Promise<void>
  // One core only: a socket's check while the tab is hidden.
  oneCore?: boolean
}

export interface Solver {
  solve(origin: string, puzzle: Puzzle, opts?: SolveOptions): Promise<Solved>
  // The path that solves for an instance, once one has.
  path(origin: string): SolverPath | null
  // Tries per second per thread: the last solve's, else what the device measured before.
  rate(): number | null
  // The threads a check uses with the device's puzzle speed.
  threads(): number
  close(): void
}

export interface SolverEnv {
  // The paths, for a pool of `threads` workers at most.
  candidates: (threads: number) => readonly Candidate[]
  cores: () => number | undefined
  device: { read(): SolverDevice; write(value: SolverDevice): boolean }
  now: () => number
}

export const deviceSolver = (env: SolverEnv): Solver => {
  let picker: PathPicker | null = null
  const pool = () => threadsFor(env.cores(), 'all-but-one')
  const threads = () => threadsFor(env.cores(), env.device.read().speed)
  const started = () => (picker ??= new PathPicker(env.candidates(pool())))
  return {
    solve: async (origin, puzzle, opts = {}) => {
      const p = started()
      const began = env.now()
      const solved = await p.solve(origin, puzzle, {
        onProgress: opts.onProgress,
        signal: opts.signal,
        turn: opts.turn,
        threads: opts.oneCore ? 1 : threads(),
      })
      env.device.write(
        noted(env.device.read(), {
          ms: env.now() - began,
          at: env.now(),
          path: p.path(origin),
          rate: p.rate(),
        })
      )
      return solved
    },
    path: origin => picker?.path(origin) ?? null,
    rate: () => picker?.rate() ?? env.device.read().rate,
    threads,
    close: () => {
      picker?.close()
      picker = null
    },
  }
}
