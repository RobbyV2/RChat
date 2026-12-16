import { appAsset } from '../api/assets'
import { webCandidates, type PathSolver } from '../trust/pick'
import type { WorkerLike } from '../trust/pool'
import { solverDevice } from '../trust/device'
import { deviceSolver, type Solver } from './solver'
import { time } from './time'

export const SOLVER_MODULE = '/pow/rchat_pow.wasm'

export interface WebSolverEnv {
  // The shell's native command, where there is a shell.
  native?: () => Promise<PathSolver | null>
  // The committed module's bytes; the app's own copy by default.
  wasm?: () => Promise<Uint8Array>
}

const spawn = (): WorkerLike =>
  new Worker(new URL('../trust/worker.ts', import.meta.url), {
    type: 'module',
  }) as unknown as WorkerLike

// The solver of a browser or a shell's web view. Where WebAssembly or workers are missing or
// blocked, trying them fails and the next path is taken.
export const webSolver = (env: WebSolverEnv = {}): Solver =>
  deviceSolver({
    candidates: threads =>
      webCandidates({
        native: env.native,
        wasm: env.wasm ?? (() => appAsset(SOLVER_MODULE)),
        spawn,
        threads,
      }),
    cores: () => (typeof navigator === 'undefined' ? undefined : navigator.hardwareConcurrency),
    device: solverDevice,
    now: () => time().now(),
  })
