import { cell } from '../place/live'
import { SolveQueue, type Handle, type Priority } from './queue'
import type { TrustKind } from './policy'

// The device's checks: one queue for every account and instance, what runs now (for the status
// chip), and the question asked before a long one.

export interface Check {
  id: number
  origin: string
  // The account it is for; null for a guest or a sign-in.
  account: string | null
  kind: TrustKind
  priority: Priority
  estimateMs: number
  startedAt: number
  // 0 to 1.
  progress: number
  cancel: () => void
}

export interface ChecksState {
  running: Check | null
  // Instances whose last check was cancelled, until a request starts the next one.
  paused: readonly string[]
}

export const checks = cell<ChecksState>({ running: null, paused: [] })

const hidden = () => typeof document !== 'undefined' && document.visibilityState === 'hidden'

let queue: SolveQueue | null = null

// One queue per device. While the tab is hidden, renewals wait; a request's or a socket's check
// runs.
export const deviceQueue = (): SolveQueue => {
  if (queue) return queue
  const made = new SolveQueue(hidden)
  if (typeof document !== 'undefined')
    document.addEventListener('visibilitychange', () => made.visibility())
  return (queue = made)
}

export const setDeviceQueue = (next: SolveQueue | null) => {
  queue?.cancelAll()
  queue = next
}

let ids = 0

// Shows a check while it runs. The returned functions move its progress and end it.
export const showCheck = (
  check: Omit<Check, 'id' | 'progress'>
): { progress: (p: number) => void; end: (cancelled: boolean) => void } => {
  const id = (ids += 1)
  const paused = checks.get().paused.filter(o => o !== check.origin)
  checks.set({ running: { ...check, id, progress: 0 }, paused })
  return {
    progress: p => {
      const s = checks.get()
      if (s.running?.id === id) checks.set({ ...s, running: { ...s.running, progress: p } })
    },
    end: cancelled => {
      const s = checks.get()
      checks.set({
        running: s.running?.id === id ? null : s.running,
        paused:
          cancelled && !s.paused.includes(check.origin) ? [...s.paused, check.origin] : s.paused,
      })
    },
  }
}

export const cancelRunning = () => checks.get().running?.cancel()

// Asked before a check estimated past 30 seconds: true goes on. Until a screen registers its
// question, long checks go on.
type SlowConfirm = (estimateMs: number, host: string) => Promise<boolean>

let slowConfirm: SlowConfirm = async () => true

export const confirmSlow: SlowConfirm = (ms, host) => slowConfirm(ms, host)

export const setSlowConfirm = (next: SlowConfirm | null) => {
  slowConfirm = next ?? (async () => true)
}

export type { Handle, Priority }
