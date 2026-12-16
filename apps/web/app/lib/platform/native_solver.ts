import type { PathSolver } from '../trust/pick'
import { PathFailed, SolveAborted } from '../trust/pool'
import { int, obj, str } from '../schema'
import type { Invoke } from './desktop'

// The shells' native solver (`pow_solve`, `pow_cancel` and the `pow-progress` event), on every
// core but one. A shell without the command fails the path, and the web paths take over.

type Register = (event: string, cb: (payload?: unknown) => void) => Promise<() => void>

const answer = obj({
  nonces: str({ max: 64 * 16 }),
  tries: int({ min: 0 }),
  elapsed_ms: int({ min: 0 }),
  threads: int({ min: 1 }),
})

const progress = obj({ id: int(), solved: int({ min: 0 }), tries: int({ min: 0 }) })

let ids = 0

export const nativePath =
  (call: Invoke, register: Register) => async (): Promise<PathSolver | null> => ({
    solve: async (puzzle, opts) => {
      const { signal } = opts
      if (signal?.aborted) throw new SolveAborted()
      ids = (ids % 0x7fffffff) + 1
      const id = ids
      const stop = await register('pow-progress', payload => {
        const p = progress.parse(payload)
        if (p.ok && p.value.id === id)
          opts.onProgress?.({ solved: p.value.solved, tries: p.value.tries })
      }).catch(() => () => {})
      if (signal?.aborted) {
        stop()
        throw new SolveAborted()
      }
      const cancel = () => void call('pow_cancel', { id }).catch(() => {})
      signal?.addEventListener('abort', cancel, { once: true })
      try {
        const raw = await call<unknown>('pow_solve', {
          id,
          challenge: puzzle.challenge,
          k: puzzle.k,
          target: puzzle.target,
          threads: opts.threads ?? 0,
        })
        const read = answer.parse(raw)
        if (!read.ok) throw new PathFailed('The native solver answered something else')
        const { nonces, tries, elapsed_ms, threads } = read.value
        return { nonces, tries, elapsedMs: elapsed_ms, threads }
      } catch (e) {
        if (signal?.aborted) throw new SolveAborted()
        throw e instanceof PathFailed
          ? e
          : new PathFailed('The native solver is missing or stopped')
      } finally {
        signal?.removeEventListener('abort', cancel)
        stop()
      }
    },
    close: () => {},
  })
