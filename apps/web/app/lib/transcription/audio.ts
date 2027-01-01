import { readAudioBytes } from '../api/transcription'
import { SNIFF_BYTES, sniff } from '../sniff'

export { readAudioBytes }

const RATE = 16_000

// decodeAudioData resamples to its context's sample rate. No output device,
// microphone or real-time playback is involved.
export async function decodeMessage(source: Blob | string, signal: AbortSignal, maxBytes?: number) {
  const bytes = await readAudioBytes(source, signal, maxBytes)
  signal.throwIfAborted()
  if (
    sniff(new Uint8Array(bytes, 0, Math.min(bytes.byteLength, SNIFF_BYTES)), true)?.kind !== 'audio'
  )
    throw new Error('This file isn’t a supported audio recording.')
  let audio: AudioBuffer
  try {
    audio = await new OfflineAudioContext(1, 1, RATE).decodeAudioData(bytes)
  } catch {
    signal.throwIfAborted()
    throw new Error(
      'This device couldn’t decode the recording. Try another browser or audio format.'
    )
  }
  // Native decoding can finish after a viewer is closed. Never proceed to a
  // model or an upload then. Bound the working set for the mix and worker.
  signal.throwIfAborted()
  const { length, numberOfChannels: channels } = audio
  if (!length || channels < 1 || audio.sampleRate !== RATE)
    throw new Error('No usable audio was found.')
  if (length > RATE * 60 * 30 || channels > 8 || channels * length > 64 * 1024 * 1024)
    throw new Error('This recording is too long or has too many channels to transcribe here.')
  if (channels === 1) return audio.getChannelData(0)
  const mono = new Float32Array(length)
  for (let c = 0; c < channels; c++) {
    const input = audio.getChannelData(c)
    for (let i = 0; i < length; i++) mono[i] += input[i] / channels
  }
  return mono
}

// Produce a plain mono PCM file, omitting the original filename, tags,
// artwork, video tracks and any other data carried by the source container.
export function wav(samples: Float32Array) {
  const bytes = new ArrayBuffer(44 + samples.length * 2)
  const data = new DataView(bytes)
  const tag = (at: number, value: string) => {
    for (let i = 0; i < value.length; i++) data.setUint8(at + i, value.charCodeAt(i))
  }
  tag(0, 'RIFF')
  data.setUint32(4, bytes.byteLength - 8, true)
  tag(8, 'WAVEfmt ')
  data.setUint32(16, 16, true)
  data.setUint16(20, 1, true)
  data.setUint16(22, 1, true)
  data.setUint32(24, RATE, true)
  data.setUint32(28, RATE * 2, true)
  data.setUint16(32, 2, true)
  data.setUint16(34, 16, true)
  tag(36, 'data')
  data.setUint32(40, samples.length * 2, true)
  for (let i = 0; i < samples.length; i++) {
    const n = Math.max(-1, Math.min(1, samples[i]))
    data.setInt16(44 + i * 2, Math.round(n * (n < 0 ? 32768 : 32767)), true)
  }
  return new Blob([bytes], { type: 'audio/wav' })
}
