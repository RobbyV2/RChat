'use client'

import { useEffect, useState } from 'react'
import { PREVIEW_MAX } from '../../lib/sniff'
import { decodeMessage } from '../../lib/transcription/audio'
import { elapsedLabel, shortClip, waveform } from '../../lib/voice_note/playback'

// A quiet row of ticks doubles as the seek bar before playback and if
// Web Audio can't decode a clip that the browser's media player can.
function path(peaks: number[]) {
  return peaks
    .map((peak, i) => {
      const height = 1 + Math.round(peak * 13)
      return `M${4 * i + 2} ${16 - height}v${height * 2}`
    })
    .join('')
}
const ticks = path(waveform(new Float32Array()))

export function Waveform({
  source,
  length,
  position,
  seek,
}: {
  source?: string | Blob
  length: number
  position: number
  seek(seconds: number): void
}) {
  const [bars, setBars] = useState(ticks)
  // Only after an explicit play, from the same local bytes. Keep just the
  // envelope and skip decoding long recordings or files over the preview cap.
  const bounded = shortClip(length)
  useEffect(() => {
    if (!bounded || !source || (typeof source === 'string' && !source.startsWith('blob:'))) return
    const controller = new AbortController()
    void decodeMessage(source, controller.signal, PREVIEW_MAX).then(
      samples => {
        if (!controller.signal.aborted) setBars(path(waveform(samples)))
      },
      () => {}
    )
    return () => controller.abort()
  }, [source, bounded])

  const value = Math.min(position, length)
  const progress = length ? (100 * value) / length : 0
  return (
    <div
      dir="ltr"
      className="relative flex min-w-0 items-center self-stretch rounded-md focus-within:outline-2 focus-within:outline-primary"
    >
      <svg
        aria-hidden
        className="h-6 w-full"
        viewBox="0 0 192 32"
        preserveAspectRatio="none"
        strokeLinecap="round"
        strokeWidth="2.6"
        stroke="currentColor"
      >
        <path d={bars} className="text-on-surface-variant/55" />
        <path
          d={bars}
          className="text-primary"
          style={{ clipPath: `inset(0 ${100 - progress}% 0 0)` }}
        />
      </svg>
      {length > 0 && (
        <span
          aria-hidden
          className="absolute h-6 w-0.5 rounded-full bg-primary"
          style={{ left: `${progress}%`, translate: `-${progress}%` }}
        />
      )}
      <input
        type="range"
        aria-label="Seek voice message"
        aria-valuetext={elapsedLabel(value, length, ' of ')}
        min={0}
        max={length || 1}
        step="any"
        disabled={!length}
        value={value}
        onChange={event => seek(event.currentTarget.valueAsNumber)}
        className="absolute inset-0 size-full cursor-pointer opacity-0 disabled:cursor-default"
      />
    </div>
  )
}
