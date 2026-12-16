import { inShell, invoke, listen } from './desktop'
import { nativePath } from './native_solver'
import type { Solver } from './solver'
import { webSolver } from './web_solver'

// The device's proof-of-work solver, made on first use: its workers start with the first check.
// The shells solve natively first.
let puzzleSolver: Solver | undefined

export const solver = (): Solver =>
  (puzzleSolver ??= webSolver(inShell() ? { native: nativePath(invoke, listen) } : {}))

export const setSolver = (next?: Solver) => {
  if (puzzleSolver !== next) puzzleSolver?.close()
  puzzleSolver = next
}
