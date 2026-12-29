import { combineSignals } from '../abort'
import { time } from '../platform/time'
import { obj, parseJson, str } from '../schema'
import { TO_REQUEST, type Secret } from '../secret'

// Use the exact destination shown at consent. Do not accept secrets in the
// authority or query, a fragment, or a cleartext connection off this device.
export function transcriptionEndpoint(value: string): string | null {
  const raw = value.trim()
  if (raw.length > 2048 || !/^https?:\/\/[^/]/i.test(raw) || /[\\?#\s\p{Cc}]/u.test(raw))
    return null
  try {
    const url = new URL(raw)
    if (url.username || url.password || raw.split('/')[2].includes('@')) return null
    if (url.protocol === 'http:' && !['localhost', '127.0.0.1', '[::1]'].includes(url.hostname))
      return null
    return url.href.length <= 2048 ? url.href : null
  } catch {
    return null
  }
}

const privacy = {
  credentials: 'omit',
  redirect: 'error',
  cache: 'no-store',
  referrerPolicy: 'no-referrer',
} as const

// Neither a server's length nor its content encoding establishes a memory bound.
async function bounded(response: Response, limit: number, signal: AbortSignal) {
  if (
    response.status !== 200 ||
    response.redirected ||
    !response.body ||
    Number(response.headers.get('content-length')) > limit
  ) {
    void response.body?.cancel().catch(() => {})
    throw new Error()
  }
  let received = 0
  const guard = new TransformStream<Uint8Array, Uint8Array>({
    transform(chunk, out) {
      received += chunk.byteLength
      if (received > limit) throw new Error()
      out.enqueue(chunk)
    },
  })
  return new Response(response.body.pipeThrough(guard, { signal })).arrayBuffer()
}

// The player already has access to these bytes. Never request additional
// grants or widen that access with the current account or browser cookies.
export async function readAudioBytes(
  source: Blob | string,
  signal: AbortSignal,
  maxBytes = 64 * 1024 * 1024
): Promise<ArrayBuffer> {
  signal.throwIfAborted()
  try {
    let bytes: ArrayBuffer
    if (typeof source === 'string') {
      if (!source.trim()) throw new Error()
      const url = new URL(source, globalThis.location?.href)
      if (!['blob:', 'https:', 'http:'].includes(url.protocol) || url.username || url.password)
        throw new Error()
      const { signal: stop, dispose } = combineSignals(signal, time().deadline(90_000))
      try {
        bytes = await bounded(await fetch(url.href, { ...privacy, signal: stop }), maxBytes, stop)
        stop.throwIfAborted()
      } finally {
        dispose()
      }
    } else {
      if (!source.size || source.size > maxBytes) throw new Error()
      bytes = await source.arrayBuffer()
    }
    signal.throwIfAborted()
    if (!bytes.byteLength || bytes.byteLength > maxBytes) throw new Error()
    return bytes
  } catch {
    signal.throwIfAborted()
    throw new Error('Couldn’t read this audio. Check that it’s still available and try again.')
  }
}

export interface TranscriptionTarget {
  endpoint: string
  endpointModel: string
  key: Secret | null
  language: string
}

const transcript = obj({ text: str({ max: 128 * 1024 }) })

// A separate request from the media read. Only the re-encoded audio, model,
// optional language and the endpoint's own key may leave the device.
export async function sendAudio(target: TranscriptionTarget, audio: Blob, signal: AbortSignal) {
  signal.throwIfAborted()
  const endpoint = transcriptionEndpoint(target.endpoint)
  if (!endpoint || endpoint !== target.endpoint || !target.endpointModel.trim())
    throw new Error('Check the transcription endpoint and model in Accessibility.')
  const body = new FormData()
  body.set('model', target.endpointModel)
  body.set('file', audio, 'audio.wav')
  if (target.language) body.set('language', target.language)
  const headers: Record<string, string> = { Accept: 'application/json' }
  if (target.key) headers.Authorization = 'Bearer ' + target.key.reveal(TO_REQUEST)
  let response: Response | undefined
  const { signal: stop, dispose } = combineSignals(signal, time().deadline(120_000))
  try {
    response = await fetch(endpoint, { ...privacy, method: 'POST', headers, body, signal: stop })
    const bytes = await bounded(response, 256 * 1024, stop)
    stop.throwIfAborted()
    const result = parseJson(new TextDecoder().decode(bytes), transcript)
    if (result.ok) return result.value.text.trim()
  } catch {
    // An error body or exception may reflect private data or credentials.
    signal.throwIfAborted()
    if (stop.aborted) throw new Error('The transcription request timed out. Try again.')
    if (!response)
      throw new Error('Couldn’t reach the endpoint. Check the address and browser access (CORS).')
    if (!response.ok)
      throw new Error(
        `Transcription failed (HTTP ${response.status}). Check the model and API key.`
      )
  } finally {
    dispose()
  }
  throw new Error('Expected a JSON transcription response with a text field.')
}
