import { runSigJob, type SigJob } from './keys'

// Signature checks of a large batch (a sync answer, a checkpoint's events) spread over workers
// that run the app's worker script, one per core but one, at most POOL_MAX. A batch smaller than
// POOL_MIN runs here, and so does a part whose worker failed.
export const POOL_MAX = 4
export const POOL_MIN = 64

export interface VerifyWorker {
  postMessage(m: unknown): void
  terminate(): void
  onmessage: ((e: { data: unknown }) => void) | null
  onerror: ((e: unknown) => void) | null
}

// What a worker answers to `{verify: {id, jobs, base}}`.
export type Verified = { verified: { id: number; ok: boolean[] } | { id: number; err: string } }

export interface VerifyPool {
  verify(jobs: readonly SigJob[]): Promise<boolean[]>
  end(): void
}

// The pool's size on a device with `cores` cores.
export const poolSize = (cores: number | undefined) =>
  Math.max(1, Math.min(POOL_MAX, (cores ?? 2) - 1))

interface Part {
  jobs: readonly SigJob[]
  done: (ok: boolean[]) => void
}

// `spawn` makes a worker; `base` is where the crypto module is served.
export function verifyPool(spawn: () => VerifyWorker, size: number, base?: string): VerifyPool {
  const workers: (VerifyWorker | null)[] = []
  const broken = new Set<number>()
  const waiting = new Map<number, Part & { at: number }>()
  let next = 1
  const here = (p: Part) => p.done(p.jobs.map(runSigJob))
  const lose = (at: number) => {
    broken.add(at)
    workers[at]?.terminate()
    workers[at] = null
    for (const [id, p] of waiting)
      if (p.at === at) {
        waiting.delete(id)
        here(p)
      }
  }
  const worker = (at: number) => {
    let w = workers[at]
    if (w) return w
    w = spawn()
    w.onmessage = e => {
      const v = (e.data as Partial<Verified> | null)?.verified
      const p = v && waiting.get(v.id)
      if (!v || !p) return
      waiting.delete(v.id)
      if ('ok' in v && v.ok.length === p.jobs.length) p.done(v.ok)
      else here(p)
    }
    w.onerror = () => lose(at)
    workers[at] = w
    return w
  }
  const send = (at: number, jobs: readonly SigJob[]) =>
    new Promise<boolean[]>(done => {
      if (broken.has(at)) return here({ jobs, done })
      const id = next++
      waiting.set(id, { jobs, done, at })
      try {
        worker(at).postMessage({ verify: { id, jobs, base } })
      } catch {
        lose(at)
      }
    })
  return {
    async verify(jobs) {
      if (jobs.length < POOL_MIN || size < 2) return jobs.map(runSigJob)
      const n = Math.min(size, Math.ceil(jobs.length / POOL_MIN))
      const per = Math.ceil(jobs.length / n)
      const parts = await Promise.all(
        Array.from({ length: n }, (_, at) => send(at, jobs.slice(at * per, (at + 1) * per)))
      )
      return parts.flat()
    },
    end() {
      for (const at of workers.keys()) lose(at)
    },
  }
}
