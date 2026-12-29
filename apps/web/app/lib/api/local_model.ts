import { localModel } from '../transcription/local_models'
import { time } from '../platform/time'

// Fixed app resources only. In a native shell the window can fetch packaged
// resources even when the WebView cannot launch a worker on the custom scheme.
export async function transcriptionAsset(name: 'worker.js' | 'ort.wasm', signal?: AbortSignal) {
  const response = await fetch('/transcription/' + name, {
    credentials: 'omit',
    redirect: 'error',
    signal,
  })
  if (!response.ok || response.headers.get('content-type')?.includes('text/html'))
    throw new Error('Couldn’t load the transcription software. Reconnect and try again.')
  return response.arrayBuffer()
}

// Only a fixed public model file can leave this worker as a request. Hugging Face
// redirects the larger weights to its storage service. The caller verifies every byte.
export async function whisperAsset(id: string, path: string) {
  const model = localModel(id)
  if (!model.files.some(file => file.path === path)) throw new Error('Unknown Whisper file.')
  return fetch(`https://huggingface.co/${model.id}/resolve/${model.revision}/${path}`, {
    credentials: 'omit',
    referrerPolicy: 'no-referrer',
    cache: 'no-store',
    signal: time().deadline(5 * 60_000),
  })
}
