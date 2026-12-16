import { bool, choice, int, nullable, obj } from '../schema'
import { defineSetting, versioned } from '../settings'
import { SOLVER_PATHS, type PuzzleSpeed, type SolverPath } from './pick'

// What this device keeps about solving, the same for every account on it: how many cores a
// check may use, whether tokens are renewed before they run out, and what the last check
// measured (its time, the path that solved it and that path's rate per thread).

export interface SolverDevice {
  speed: PuzzleSpeed
  renewAhead: boolean
  lastMs: number | null
  lastAt: number | null
  path: SolverPath | null
  rate: number | null
}

export const SOLVER_DEVICE_DEFAULTS: SolverDevice = {
  speed: 'all-but-one',
  renewAhead: true,
  lastMs: null,
  lastAt: null,
  path: null,
  rate: null,
}

const SPEEDS = ['all-but-one', 'half', 'one'] as const satisfies readonly PuzzleSpeed[]

const count = nullable(int({ min: 0 }))

const fields = obj({
  speed: choice(...SPEEDS),
  renewAhead: bool,
  lastMs: count,
  lastAt: count,
  path: nullable(choice(...(SOLVER_PATHS as readonly SolverPath[]))),
  rate: count,
})

export const solverDevice = defineSetting<SolverDevice>({
  scope: 'device',
  key: () => 'rchat_pow_device',
  ...versioned(1, fields, value => ({ ...value }), SOLVER_DEVICE_DEFAULTS),
})

export interface SolveNote {
  ms: number
  at: number
  path: SolverPath | null
  rate: number | null
}

// The device's record after a check: its time, and the path and rate when the solve measured
// them.
export const noted = (device: SolverDevice, note: SolveNote): SolverDevice => ({
  ...device,
  lastMs: Math.max(0, Math.round(note.ms)),
  lastAt: Math.max(0, Math.round(note.at)),
  path: note.path ?? device.path,
  rate: note.rate !== null && note.rate > 0 ? Math.round(note.rate) : device.rate,
})
