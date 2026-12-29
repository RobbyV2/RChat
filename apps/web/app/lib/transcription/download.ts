import { combineSignals } from '../abort'
import { cell } from '../place/live'
import type { Plan } from './preferences'

interface Progress {
  model: string
  percent: number
  hidden: boolean
  highlight: number
  dismiss(): void
  cancel(): void
}

type Prepare = (
  model: string,
  options: { signal: AbortSignal; onProgress(fraction: number): void }
) => Promise<void>

// Only model files are shared across this window. The caller that confirmed the
// download keeps its own audio, permission and navigation lifetime.
export function createModelDownloads() {
  const jobs = cell<readonly Progress[]>([])
  const active = (model: string) => jobs.get().some(job => job.model === model)
  const reveal = ({ prefs, signal }: Plan) => {
    if (prefs.provider !== 'local' || signal.aborted || !active(prefs.model)) return false
    jobs.set(all =>
      all.map(job =>
        job.model === prefs.model ? { ...job, hidden: false, highlight: job.highlight + 1 } : job
      )
    )
    return true
  }

  // A repeated press reveals the first operation. It cannot attach a second
  // transcript or start another call when the download finishes.
  const start = async (plan: Plan, prepare: Prepare) => {
    if (plan.prefs.provider !== 'local' || plan.signal.aborted || reveal(plan)) return false
    const { model } = plan.prefs
    const controller = new AbortController()
    const { signal, dispose } = combineSignals(plan.signal, controller.signal)
    const cancel = () => controller.abort()
    const update = (patch: Partial<Progress>) =>
      jobs.set(all => all.map(job => (job.cancel === cancel ? { ...job, ...patch } : job)))
    const dismiss = () => update({ hidden: true })
    const finish = () => jobs.set(all => all.filter(job => job.cancel !== cancel))
    signal.addEventListener('abort', finish, { once: true })
    jobs.set(all => [{ model, percent: 0, hidden: false, highlight: 0, cancel, dismiss }, ...all])
    try {
      await prepare(model, {
        signal,
        onProgress: fraction => {
          if (!signal.aborted) update({ percent: Math.round(fraction * 100) })
        },
      })
      return !signal.aborted
    } catch (error) {
      if (signal.aborted) return false
      throw error
    } finally {
      signal.removeEventListener('abort', finish)
      dispose()
      if (!signal.aborted) finish()
    }
  }
  return { jobs, active, reveal, start }
}

export const modelDownloads = createModelDownloads()
