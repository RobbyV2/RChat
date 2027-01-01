import { fmtSize } from '../bytes'
import type { Cancel, Time } from '../clock'
import { RAW_MIC, type Mic } from '../mic'
import { mediaError } from '../rules'
import { PREVIEW_MAX } from '../sniff'
import { recordedMp4 } from './record_mp4'
import { recordedWebm } from './record_webm'

export const RECORD_SECONDS = 10 * 60
export const recordingLimit = (bytes = PREVIEW_MAX) =>
  Number.isSafeInteger(bytes) && bytes > 0 ? Math.min(bytes, PREVIEW_MAX) : 0

const types = ['audio/webm;codecs=opus', 'audio/mp4;codecs=mp4a.40.2', 'audio/webm', 'audio/mp4']
const container = (label: string) => label.split(';')[0].trim().toLowerCase()
const unsupported = 'Voice recording is unavailable here. Try attaching an audio file instead.'
const interrupted = 'Recording stopped unexpectedly. Check your microphone and try again.'
const tooBig = (bytes: number) =>
  new Error(`Record a shorter message to fit the ${fmtSize(bytes)} limit.`)

function recorderFor(stream: MediaStream) {
  for (const mimeType of types) {
    try {
      if (MediaRecorder.isTypeSupported?.(mimeType) === false) continue
      return new MediaRecorder(stream, { mimeType, audioBitsPerSecond: 64000 })
    } catch {
      // Some browsers report support for a codec but reject the options.
    }
  }
  try {
    return new MediaRecorder(stream)
  } catch {
    throw new Error(unsupported)
  }
}

// Native recorders may add codec parameters or leave the type blank. The
// container, audio track and samples must agree with any type they did give.
export async function recordingFile(parts: Blob[], type: string, started: number, max: number) {
  const data = new Blob(parts)
  if (!data.size) throw new Error('No audio was recorded. Try recording for a little longer.')
  if (data.size > max) throw tooBig(max)
  const bytes = new Uint8Array(await data.arrayBuffer())
  const mp4 = String.fromCharCode(...bytes.subarray(4, 8)) === 'ftyp'
  const mime = mp4 ? 'audio/mp4' : 'audio/webm'
  const stamp = new Date(started).toISOString().slice(0, 19).replace(/[-:]/g, '').replace('T', '-')
  const name = `voice-${stamp}.${mp4 ? 'm4a' : 'webm'}`
  let file: File
  try {
    for (const label of [type, ...parts.map(part => part.type)]) {
      if (label && container(label) !== mime) throw new Error()
    }
    file = new File(mp4 ? recordedMp4(bytes) : recordedWebm(bytes), name, {
      type: mime,
      lastModified: started,
    })
  } catch {
    throw new Error('Couldn’t read this recording. Try again or attach an audio file.')
  }
  if (file.size > max) throw tooBig(max)
  return file
}

export type RecordingStep =
  { kind: 'recording'; stop: () => void; started: number } | { kind: 'finishing' }

interface Request {
  time: Time
  device: string
  signal: AbortSignal
  maxBytes: number
  update(step: RecordingStep): void
}

// Stop releases the microphone immediately. Keep the final dataavailable
// event for a preview. Cancellation discards all chunks, including late ones.
export async function recordVoice({ time, device, signal, maxBytes, update }: Request) {
  signal.throwIfAborted()
  const max = recordingLimit(maxBytes)
  if (!max || typeof MediaRecorder !== 'function') throw new Error(unsupported)
  let mic: Mic
  try {
    mic = await RAW_MIC.capture(device, signal)
  } catch (error) {
    throw mediaError(error, 'microphone', 'record a voice message', !!device)
  }
  let released = false
  const release = () => {
    if (!released) mic.stop()
    released = true
  }
  const parts: Blob[] = []
  let bytes = 0
  let started = 0
  let mime = ''
  try {
    signal.throwIfAborted()
    if (!mic.input || mic.input.readyState === 'ended' || mic.stream.getTracks().length !== 1)
      throw new Error(interrupted)
    const recorder = recorderFor(mic.stream)
    await new Promise<void>((resolve, reject) => {
      let timer: Cancel | undefined
      let stopping = false
      let done = false
      const finish = (error?: Error) => {
        if (done) return
        done = true
        timer?.()
        signal.removeEventListener('abort', abort)
        mic.input?.removeEventListener('ended', fail)
        recorder.onstart = recorder.ondataavailable = recorder.onstop = recorder.onerror = null
        try {
          if (recorder.state !== 'inactive') recorder.stop()
        } catch {
          error = new Error(interrupted)
        }
        release()
        if (error) reject(error)
        else resolve()
      }
      const abort = () => finish(new DOMException('Recording cancelled', 'AbortError'))
      const fail = () => finish(new Error(interrupted))
      const acceptType = (label: string) => {
        if (!label) return true
        const type = container(label)
        if (!types.includes(type) || (mime && type !== mime)) {
          finish(new Error(unsupported))
          return false
        }
        mime = type
        return true
      }
      const stop = () => {
        if (stopping || done) return
        stopping = true
        update({ kind: 'finishing' })
        timer?.()
        timer = time.after(5000, fail)
        try {
          recorder.stop()
          release()
        } catch {
          fail()
        }
      }
      recorder.onerror = fail
      recorder.onstart = () => acceptType(recorder.mimeType)
      recorder.onstop = () => (stopping ? finish() : fail())
      recorder.ondataavailable = ({ data }) => {
        if (done || !data.size) return
        if (!acceptType(recorder.mimeType) || !acceptType(data.type)) return
        bytes += data.size
        if (bytes > max) return finish(tooBig(max))
        parts.push(data)
        // Leave space for the last packet and the finalized container.
        if (bytes + data.size + 1024 >= max) stop()
      }
      mic.input?.addEventListener('ended', fail)
      signal.addEventListener('abort', abort, { once: true })
      try {
        if (!acceptType(recorder.mimeType)) return
        recorder.start(1000)
        if (done || stopping || !acceptType(recorder.mimeType)) return
        started = time.now()
        timer = time.after(RECORD_SECONDS * 1000, stop)
        update({ kind: 'recording', started: time.elapsed(), stop })
      } catch {
        fail()
      }
    })
  } finally {
    release()
  }
  signal.throwIfAborted()
  const file = await recordingFile(parts, mime, started, max)
  signal.throwIfAborted()
  return file
}
