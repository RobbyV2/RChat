import type { Scheduler } from '../clock'
import { fileKind } from '../file_card'
import { guessKind, kindOf, PREVIEW_MAX, SNIFF_BYTES, sniff } from '../sniff'
import { fmtDuration } from '../voice_layout'

// A claim can offer the play button. Only a bounded, verified attachment
// goes to the player and the transcript reader.
export function audioCandidate(name: string, mime: string | null, size: number | null) {
  if (!size || !Number.isSafeInteger(size) || size < 0 || size > PREVIEW_MAX) return false
  return (
    fileKind(name, mime) === 'audio' &&
    (guessKind(name) === 'audio' ||
      kindOf((mime ?? '').split(';')[0].trim().toLowerCase()) === 'audio')
  )
}

export async function audioBlob(blob: Blob | null) {
  if (!blob?.size || blob.size > PREVIEW_MAX) return null
  const head = new Uint8Array(await blob.slice(0, SNIFF_BYTES).arrayBuffer())
  const type = sniff(head, true)
  return type?.kind === 'audio' ? blob.slice(0, blob.size, type.mime) : null
}

export const speeds = [1, 1.25, 1.5, 2, 0.75] as const
export const duration = (seconds: number) => (Number.isFinite(seconds) && seconds > 0 ? seconds : 0)
// Allow the final recorder packet beyond the ten-minute capture limit.
export const shortClip = (length: number) => length > 0 && length <= 601

export function elapsedLabel(position: number, length: number, separator = ' / ') {
  const total = Math.ceil(length)
  const at = position >= length ? total : Math.floor(position)
  return fmtDuration(at) + separator + fmtDuration(total)
}

// Some media backends advertise the full WebM as seekable, then ignore
// currentTime or remain stuck seeking. Give a local file time to settle
// and cancel the check on a newer seek, a successful seek or detach.
export function seekAudio(
  audio: Pick<
    HTMLMediaElement,
    'currentTime' | 'seeking' | 'addEventListener' | 'removeEventListener'
  >,
  clock: Scheduler,
  target: number,
  recover: () => void
) {
  const cancel = clock.after(500, () => {
    finish()
    if (audio.seeking || Math.abs(audio.currentTime - target) > 0.05) recover()
  })
  const finish = () => {
    cancel()
    audio.removeEventListener('seeked', finish)
  }
  audio.addEventListener('seeked', finish)
  audio.currentTime = target
  return finish
}

// A detached element can continue playing, even after revoking its URL.
export function holdMedia<T extends Pick<HTMLMediaElement, 'pause'>>(
  element: T | null,
  ref?: { current: T | null }
) {
  if (!element) return
  if (ref) ref.current = element
  return () => {
    element.pause()
    if (ref?.current === element) ref.current = null
  }
}

// A fixed-width peak envelope. Compress the dynamic range so quieter
// speech is still visible next to loud consonants.
export function waveform(samples: Float32Array) {
  const peaks = new Array<number>(48).fill(0)
  let max = 0
  for (let i = 0; i < samples.length; i++) {
    const level = Math.abs(samples[i])
    if (!Number.isFinite(level)) continue
    const bin = Math.floor((i * peaks.length) / samples.length)
    if (level > peaks[bin]) peaks[bin] = level
    if (level > max) max = level
  }
  return max ? peaks.map(p => Math.sqrt(p / max)) : peaks
}
