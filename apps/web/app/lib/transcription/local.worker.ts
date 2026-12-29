import { env, pipeline, WhisperTextStreamer, WhisperTokenizer } from '@huggingface/transformers'
import { transcriptionAsset, whisperAsset } from '../api/local_model'
import { probeWasm, wasmSimd } from '../capabilities'
import { ensureModel, modelReader } from './local_cache'
import { localModel, type LocalModel } from './local_models'

export interface Job {
  model: string
  allowDownload: boolean
  samples?: Float32Array
  language?: string
  // The shell supplies its local WASM bytes on the worker's first request.
  runtime?: ArrayBuffer
}

export type Reply = { progress: number } | { text: string } | { error: string }
const reply = (message: Reply) => self.postMessage(message)

async function load(model: LocalModel, runtime: ArrayBuffer) {
  // Only the bundled ONNX factory and our own binary may run. No CDN lookup,
  // streaming MIME requirement, auxiliary worker, or import relative to a blob.
  const wasm = env.backends.onnx.wasm
  if (!wasm) throw new Error('WebAssembly unavailable.')
  wasm.wasmPaths = undefined
  wasm.wasmBinary = runtime
  wasm.numThreads = 1
  wasm.proxy = false
  wasm.initTimeout = 60_000
  env.useWasmCache = false
  env.useBrowserCache = false
  env.useFSCache = false
  env.useFS = false
  env.allowLocalModels = true
  env.allowRemoteModels = false
  env.hfToken = null
  env.localModelPath = '/models/'
  env.fetch = modelReader(model)
  const recognize = await pipeline('automatic-speech-recognition', model.id, {
    local_files_only: true,
    device: 'wasm',
    dtype: 'q8',
    session_options: { enableCpuMemArena: false, enableMemPattern: false },
  }).finally(() => {
    wasm.wasmBinary = undefined
  })
  const { tokenizer } = recognize
  if (!(tokenizer instanceof WhisperTokenizer)) throw new Error('Invalid Whisper tokenizer.')
  return {
    recognize,
    tracker: (done: () => void) =>
      new WhisperTextStreamer(tokenizer, { callback_function() {}, on_finalize: done }),
  }
}

// The page gives a worker one model and one request at a time. Keep just the
// recognizer warm between call segments. Terminating the worker also stops WASM.
let recognizer: Awaited<ReturnType<typeof load>> | undefined

async function run({ model, allowDownload, samples, language, runtime }: Job) {
  const spec = localModel(model)
  if (samples && (!(samples instanceof Float32Array) || !samples.every(Number.isFinite)))
    throw new Error('The recording contains invalid audio samples.')
  if (!probeWasm() || !self.crypto?.subtle)
    throw new Error('Local transcription requires WebAssembly and a secure connection.')
  if (!wasmSimd())
    throw new Error('Whisper needs WebAssembly SIMD. Update your browser or operating system.')
  if (!recognizer) {
    // The CPU build uses shared linear memory even with a single thread.
    // Test the actual API, since SharedArrayBuffer can be hidden on the page.
    try {
      new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true })
    } catch {
      throw new Error(
        'Whisper needs shared WebAssembly memory. Update your browser or operating system.'
      )
    }
  }
  let last = -1
  const progress = (fraction: number) => {
    const percent = Math.min(99, Math.floor(fraction * 100))
    if (percent <= last) return
    last = percent
    reply({ progress: percent / 100 })
  }
  progress(0)
  if (!recognizer) {
    let binary: ArrayBuffer
    try {
      binary = runtime ?? (await transcriptionAsset('ort.wasm'))
      if (new DataView(binary).getUint32(0) !== 0x0061736d) throw new Error()
    } catch {
      throw new Error('Couldn’t load the transcription software. Reconnect and try again.')
    }
    progress(0.05)
    await ensureModel(
      spec,
      allowDownload,
      n => progress(0.05 + n * (samples ? 0.45 : 0.85)),
      whisperAsset
    )
    try {
      recognizer = await load(spec, binary)
    } catch (error) {
      if (error instanceof Error && error.message.includes('damaged model')) throw error
      throw new Error(
        'Couldn’t start Whisper on this device. Close other apps or try Whisper Tiny.',
        { cause: error }
      )
    }
  } else {
    // A different tab may have removed the model since this worker started.
    await ensureModel(spec, allowDownload, n => progress(n * (samples ? 0.5 : 0.9)), whisperAsset)
  }
  if (!samples) return ''

  const start = last > 0 ? 0.6 : 0.1
  progress(start)
  // Whisper merges overlapping 30-second windows. A streamer reports the end of
  // each generation without logging or publishing partial text.
  const windows = 1 + Math.max(0, Math.ceil((samples.length / 16_000 - 30) / 20))
  let complete = 0
  try {
    const result = await recognizer.recognize(samples, {
      task: 'transcribe',
      language: language || 'en',
      chunk_length_s: 30,
      stride_length_s: 5,
      streamer: recognizer.tracker(() => progress(start + (0.99 - start) * (++complete / windows))),
    })
    return result.text.trim()
  } catch (error) {
    if (error instanceof Error && error.message.startsWith('Language "'))
      throw new Error('Whisper doesn’t support this language code.', { cause: error })
    throw new Error(
      'Whisper couldn’t transcribe this recording. Try a shorter clip or a smaller model.',
      { cause: error }
    )
  }
}

self.onmessage = ({ data }: MessageEvent<Job>) => {
  run(data).then(
    text => reply({ text }),
    (error: unknown) =>
      reply({ error: error instanceof Error ? error.message : 'Local transcription failed.' })
  )
}
