import { whisperAsset } from '../api/local_model'
import { probeWasm } from '../capabilities'
import { ensureModel, modelReader } from './local_cache'
import { localModel, type LocalModel } from './local_models'

export interface Job {
  model: string
  allowDownload: boolean
  samples?: Float32Array
  language?: string
}

export type Reply = { progress: number } | { text: string } | { error: string }
const reply = (message: Reply) => self.postMessage(message)

async function load(model: LocalModel) {
  // Always import the app's own runtime. Override ONNX's CDN defaults before creating
  // a session. One WASM thread works without cross-origin isolation on mobile too.
  const path = '/transcription/'
  const { env, pipeline, WhisperTextStreamer, WhisperTokenizer } = (await import(
    /* webpackIgnore: true */ /* turbopackIgnore: true */ `${path}transformers.js`
  )) as typeof import('@huggingface/transformers')
  const wasm = env.backends.onnx.wasm
  if (!wasm) throw new Error('WebAssembly unavailable.')
  wasm.wasmPaths = { mjs: path + 'ort.js', wasm: path + 'ort.wasm' }
  wasm.numThreads = 1
  wasm.proxy = false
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

async function run({ model, allowDownload, samples, language }: Job) {
  const spec = localModel(model)
  if (samples && (!(samples instanceof Float32Array) || !samples.every(Number.isFinite)))
    throw new Error('The recording contains invalid audio samples.')
  if (!probeWasm() || !self.crypto?.subtle)
    throw new Error('Local transcription requires WebAssembly and a secure connection.')
  let last = -1
  const progress = (fraction: number) => {
    const percent = Math.min(99, Math.floor(fraction * 100))
    if (percent <= last) return
    last = percent
    reply({ progress: percent / 100 })
  }
  const download = samples ? 0.5 : 0.9
  progress(0)
  await ensureModel(spec, allowDownload, n => progress(n * download), whisperAsset)
  if (!recognizer) {
    try {
      recognizer = await load(spec)
    } catch {
      throw new Error(
        'Couldn’t start Whisper. Reconnect to load the app files or try a smaller model.'
      )
    }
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
