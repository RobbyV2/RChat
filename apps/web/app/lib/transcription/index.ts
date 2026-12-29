import { combineSignals } from '../abort'
import { sendAudio } from '../api/transcription'
import { cell } from '../place/live'
import { wav } from './audio'
import { modelDownloads } from './download'
import { localTranscribe, prepareLocalModel, removeLocalModel } from './local'
import type { Plan } from './preferences'

export { decodeMessage, readAudioBytes } from './audio'
export {
  transcriptionOptions,
  transcriptionEndpoint,
  spokenLanguages,
  type Plan,
  type Options,
} from './preferences'
export { hasLocalModel, LOCAL_MODELS } from './local'

// All accounts on the device share the model files, never the audio or text.
export const modelRevision = cell<{ model: string } | null>(null)

export async function downloadModel(plan: Plan) {
  const ready = await modelDownloads.start(plan, prepareLocalModel)
  if (ready) modelRevision.set({ model: plan.prefs.model })
  return ready
}

export async function removeModel(model: string) {
  await removeLocalModel(model)
  modelRevision.set({ model })
}

// The caller grants access to one message or call. There is no fallback to
// another provider or automatic download if the model has been evicted.
export function approvedTranscriber(plan: Plan, lifetime: AbortSignal) {
  const { prefs, key } = plan
  return async (
    samples: Float32Array,
    request: AbortSignal,
    progress?: (fraction: number) => void
  ) => {
    const { signal, dispose } = combineSignals(plan.signal, lifetime, request)
    try {
      signal.throwIfAborted()
      if (!samples.length) return ''
      if (prefs.provider === 'local') {
        const text = await localTranscribe(samples, prefs.model, {
          signal,
          onProgress: progress,
          allowDownload: false,
          language: prefs.language || undefined,
        })
        signal.throwIfAborted()
        return text.trim()
      }

      // Keep each WAV below the usual 25 MB transcription upload limit. A
      // cancellation between parts must also prevent the next upload.
      const part = 16_000 * 60 * 10
      const lines: string[] = []
      for (let at = 0; at < samples.length; at += part) {
        signal.throwIfAborted()
        const audio = wav(samples.subarray(at, at + part))
        const text = await sendAudio({ ...prefs, key }, audio, signal)
        signal.throwIfAborted()
        if (text) lines.push(text)
        progress?.(Math.min(1, (at + part) / samples.length))
      }
      return lines.join('\n')
    } finally {
      dispose()
    }
  }
}
