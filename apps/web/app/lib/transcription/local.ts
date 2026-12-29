import type { Cancel } from '../clock'
import { transcriptionAsset } from '../api/local_model'
import { inShell } from '../platform/desktop'
import { time } from '../platform/time'
import type { Job, Reply } from './local.worker'
import { localModel } from './local_models'

export { LOCAL_MODELS } from './local_models'

interface Options {
  signal: AbortSignal
  onProgress?: (fraction: number) => void
}

interface Task extends Options {
  job: Job
  boot?: Cancel
  resolve: (text: string) => void
  reject: (reason: unknown) => void
  cancel: () => void
}

// One inference at a time, including when a voice note and live captions overlap.
// A queued cancellation never interrupts someone else's current request.
const queue: Task[] = []
let engine: { worker: Worker; model: string; url?: string } | undefined
let idle: Cancel | undefined
const removing = new Set<string>()

function stop() {
  idle?.()
  idle = undefined
  engine?.worker.terminate()
  if (engine?.url) URL.revokeObjectURL(engine.url)
  engine = undefined
}

function finish(task: Task, result: { text: string } | { error: unknown }) {
  const at = queue.indexOf(task)
  if (at < 0) return
  queue.splice(at, 1)
  task.boot?.()
  task.signal.removeEventListener('abort', task.cancel)
  if ('error' in result) {
    if (at === 0) stop()
    task.reject(result.error)
  } else {
    task.resolve(result.text)
  }
  if (at !== 0) return
  if (queue.length) start(queue[0])
  else if (engine) {
    // Release references to the just-finished request (including its PCM).
    engine.worker.onmessage = engine.worker.onmessageerror = engine.worker.onerror = null
    idle = time().after(60_000, stop)
  }
}

async function start(task: Task) {
  // Several pending jobs can share one account or call lifetime. Its first abort
  // listener can reach the next job before that job's own listener has run.
  if (task.signal.aborted) return task.cancel()
  const { job } = task
  const failed = () =>
    finish(task, {
      error: new Error('Couldn’t run the local transcription worker on this device.'),
    })
  try {
    idle?.()
    let runtime: ArrayBuffer | undefined
    if (engine?.model !== job.model) {
      stop()
      // Some WebViews neither boot a rejected worker nor deliver an error event.
      // Bound only startup, never the model download or audio processing.
      const boot = new AbortController()
      const timeout = time().after(60_000, failed)
      task.boot = () => {
        timeout()
        boot.abort()
      }
      if (inShell()) {
        // WKWebView can load packaged assets in the page but decline to resolve
        // a custom-scheme worker or a module imported by that worker.
        const [script, binary] = await Promise.all([
          transcriptionAsset('worker.js', boot.signal),
          transcriptionAsset('ort.wasm', boot.signal),
        ])
        if (queue[0] !== task || task.signal.aborted) return
        const url = URL.createObjectURL(new Blob([script], { type: 'text/javascript' }))
        try {
          engine = { model: job.model, worker: new Worker(url, { type: 'module' }), url }
        } catch (error) {
          URL.revokeObjectURL(url)
          throw error
        }
        runtime = binary
      } else {
        engine = {
          model: job.model,
          worker: new Worker('/transcription/worker.js', { type: 'module' }),
        }
      }
    }
    const { worker } = engine
    worker.onerror = worker.onmessageerror = failed
    worker.onmessage = ({ data }: MessageEvent<Reply>) => {
      if (queue[0] !== task) return
      task.boot?.()
      task.boot = undefined
      if ('error' in data) return finish(task, { error: new Error(data.error) })
      if ('progress' in data) {
        task.onProgress?.(data.progress)
        return
      }
      finish(task, data)
      task.onProgress?.(1)
    }
    // Only copy the requested slice. The player may still need the original buffer.
    const samples = job.samples?.slice()
    const transfer: Transferable[] = samples ? [samples.buffer] : []
    if (runtime) transfer.push(runtime)
    worker.postMessage(runtime ? { ...job, samples, runtime } : { ...job, samples }, transfer)
  } catch {
    failed()
  }
}

function enqueue(job: Job, { signal, onProgress }: Options) {
  signal.throwIfAborted()
  localModel(job.model)
  if (removing.has(job.model)) throw new Error('This model is being removed.')
  if (queue.length >= 8) throw new Error('Local transcription is busy. Try again in a moment.')
  return new Promise<string>((resolve, reject) => {
    const task: Task = {
      job,
      signal,
      onProgress,
      resolve,
      reject,
      cancel: () =>
        finish(task, { error: signal.reason ?? new DOMException('Cancelled', 'AbortError') }),
    }
    signal.addEventListener('abort', task.cancel, { once: true })
    if (queue.push(task) === 1) start(task)
  })
}

export async function hasLocalModel(model: string): Promise<boolean> {
  const spec = localModel(model)
  const { cachedModel } = await import('./local_cache')
  return !removing.has(model) && cachedModel(spec)
}

export async function prepareLocalModel(model: string, options: Options): Promise<void> {
  await enqueue({ model, allowDownload: true }, options)
}

export async function removeLocalModel(model: string): Promise<void> {
  localModel(model)
  removing.add(model)
  try {
    for (const task of [...queue].reverse()) if (task.job.model === model) task.cancel()
    if (engine?.model === model) stop()
    const { deleteModel } = await import('./local_cache')
    await deleteModel(model)
  } finally {
    removing.delete(model)
  }
}

/** Mono PCM at 16 kHz. A missing model can only download with explicit permission. */
export async function localTranscribe(
  samples: Float32Array,
  model: string,
  options: Options & { allowDownload: boolean; language?: string }
): Promise<string> {
  options.signal.throwIfAborted()
  if (!(samples instanceof Float32Array) || samples.length > 16_000 * 60 * 30)
    throw new Error('Local transcription needs a recording of up to 30 minutes.')
  if (!samples.length) return ''
  return enqueue(
    { model, samples, allowDownload: options.allowDownload, language: options.language },
    options
  )
}
