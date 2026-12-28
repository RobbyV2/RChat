import { localModel } from '../transcription/local_models'
import { time } from '../platform/time'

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
